//! The sites whose ads the user allows.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;

use url::Url;

/// Keeps them in a file, one per line, which the engine reads each time that it has to know.
pub(crate) struct Ads {
    file: File,
    allowed: BTreeSet<String>,
}

impl Ads {
    /// From the folder with the rules for ads.
    pub(crate) fn open(folder: &Path) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join(knui_wire::ALLOWED_SITES))?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let allowed = text.lines().map(str::to_owned).collect();
        Ok(Self { file, allowed })
    }

    pub(crate) fn allows(&self, site: &str) -> bool {
        self.allowed.contains(site)
    }

    /// Allows the ads of a site, or no longer.
    pub(crate) fn toggle(&mut self, site: String) -> io::Result<()> {
        if !self.allowed.remove(&site) {
            self.allowed.insert(site);
        }
        let text: String = self.allowed.iter().flat_map(|site| [site, "\n"]).collect();
        // In place: the engine and its pages keep the file open, and pages can't open another.
        self.file.write_all_at(text.as_bytes(), 0)?;
        self.file.set_len(text.len() as u64)
    }
}

/// The site at an address that can have ads.
pub(crate) fn site(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https");
    url.host_str().filter(|_| is_web).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_sites_are_kept_in_the_same_file() {
        let folder = std::env::temp_dir().join(format!("knui-ads-{}", std::process::id()));
        let mut ads = Ads::open(&folder).unwrap();
        let reader = File::open(folder.join(knui_wire::ALLOWED_SITES)).unwrap();
        for site in ["news.example", "a.example", "news.example"] {
            ads.toggle(site.into()).unwrap();
        }
        let mut text = [0; 64];
        let read = reader.read_at(&mut text, 0).unwrap();
        assert_eq!(&text[..read], b"a.example\n");
        let ads = Ads::open(&folder).unwrap();
        assert!(ads.allows("a.example") && !ads.allows("news.example"));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn only_web_pages_have_a_site() {
        let news = site("https://News.example:8080/a?b");
        assert_eq!(news.as_deref(), Some("news.example"));
        assert_eq!(site("file:///home/a.html"), None);
        assert_eq!(site("about:blank"), None);
    }
}
