//! Files that pages save. They go to one folder, without a question.

use std::ffi::c_int;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use cef::*;
use knui_wire::{DownloadId, Event, Progress};

use crate::Input;
use crate::handlers::Outlet;

/// Makes an empty file, which the download then replaces, so that two downloads never get the same.
fn reserve(folder: &Path, suggested: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let name = Path::new(suggested)
        .file_name()
        .unwrap_or("download".as_ref());
    let mut path = folder.join(name);
    for number in 1.. {
        match File::create_new(&path) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let name = Path::new(name);
        let stem = name.file_stem().unwrap_or_default().display();
        path.set_file_name(match name.extension() {
            Some(extension) => format!("{stem} ({number}).{}", extension.display()),
            None => format!("{stem} ({number})"),
        });
    }
    Ok(path)
}

/// Removes what [`reserve`] made for a download that failed.
pub(crate) fn free(path: &Path) {
    if fs::metadata(path).is_ok_and(|file| file.len() == 0) {
        let _ = fs::remove_file(path);
    }
}

fn progress(item: &DownloadItem) -> Progress {
    if item.is_complete() == 1 {
        Progress::Saved(CefString::from(&item.full_path()).to_string())
    } else if item.is_canceled() == 1 || item.is_interrupted() == 1 {
        Progress::Failed
    } else {
        // Chromium says -1 if it doesn't know.
        let percent = u8::try_from(item.percent_complete()).ok();
        Progress::Running { percent }
    }
}

wrap_download_handler! {
    pub(crate) struct PageDownloads { outlet: Outlet }

    impl DownloadHandler {
        fn can_download(&self, _browser: Option<&mut Browser>, _url: Option<&CefString>, _method: Option<&CefString>) -> c_int {
            (!self.outlet.is_for_agents()).into()
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            item: Option<&mut DownloadItem>,
            suggested: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> c_int {
            let (Some(item), Some(suggested), Some(callback)) = (item, suggested, callback) else { return 0 };
            match reserve(&self.outlet.downloads, &suggested.to_string()) {
                Ok(path) => {
                    callback.cont(Some(&path.to_string_lossy().as_ref().into()), 0);
                    self.outlet.send(Input::Saves { id: DownloadId(item.id()), path });
                    1
                }
                Err(error) => {
                    eprintln!("knui-web: can't save in {}: {error}", self.outlet.downloads.display());
                    self.outlet.event(Event::Download {
                        page: self.outlet.place.page(),
                        id: DownloadId(item.id()),
                        name: suggested.to_string(),
                        progress: Progress::Failed,
                    });
                    0
                }
            }
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let (Some(item), Some(callback)) = (item, callback) else { return };
            self.outlet.send(Input::Download {
                page: self.outlet.place.page(),
                id: DownloadId(item.id()),
                progress: progress(item),
                callback: callback.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_never_share_a_file_and_stay_in_the_folder() {
        let folder = std::env::temp_dir().join(format!("knui-downloads-{}", std::process::id()));
        let saved = [
            "a.tar.gz",
            "a.tar.gz",
            "../../a.tar.gz",
            "..",
            "none",
            "none",
        ]
        .map(|name| reserve(&folder, name).unwrap());
        fs::remove_dir_all(&folder).unwrap();
        let expected = [
            "a.tar.gz",
            "a.tar (1).gz",
            "a.tar (2).gz",
            "download",
            "none",
            "none (1)",
        ];
        assert_eq!(saved, expected.map(|name| folder.join(name)));
    }
}
