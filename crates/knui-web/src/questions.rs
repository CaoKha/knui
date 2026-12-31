//! What a page asks of its user. CEF waits for a [`Reply`], and the app shows the [`Question`].

use std::ffi::c_int;
use std::mem;

use cef::sys::{
    cef_media_access_permission_types_t as Media, cef_permission_request_types_t as Permission,
};
use cef::*;
use knui_wire::{Answer, FileKind, MenuLine, Pick, Question, Use};

use crate::Input;
use crate::handlers::{Outlet, site, site_of};

const MEDIA: [(Media, Use); 4] = [
    (
        Media::CEF_MEDIA_PERMISSION_DEVICE_AUDIO_CAPTURE,
        Use::Microphone,
    ),
    (
        Media::CEF_MEDIA_PERMISSION_DEVICE_VIDEO_CAPTURE,
        Use::Camera,
    ),
    (
        Media::CEF_MEDIA_PERMISSION_DESKTOP_AUDIO_CAPTURE,
        Use::Sound,
    ),
    (
        Media::CEF_MEDIA_PERMISSION_DESKTOP_VIDEO_CAPTURE,
        Use::Screen,
    ),
];

/// Everything else is refused without asking.
const PERMISSIONS: [(Permission, Use); 11] = [
    (Permission::CEF_PERMISSION_TYPE_CAMERA_STREAM, Use::Camera),
    (Permission::CEF_PERMISSION_TYPE_MIC_STREAM, Use::Microphone),
    (Permission::CEF_PERMISSION_TYPE_GEOLOCATION, Use::Location),
    (Permission::CEF_PERMISSION_TYPE_CLIPBOARD, Use::Clipboard),
    (
        Permission::CEF_PERMISSION_TYPE_MULTIPLE_DOWNLOADS,
        Use::ManyDownloads,
    ),
    (
        Permission::CEF_PERMISSION_TYPE_FILE_SYSTEM_ACCESS,
        Use::Files,
    ),
    (
        Permission::CEF_PERMISSION_TYPE_LOCAL_NETWORK,
        Use::LocalNetwork,
    ),
    (
        Permission::CEF_PERMISSION_TYPE_LOCAL_NETWORK_ACCESS_DEPRECATED,
        Use::LocalNetwork,
    ),
    (
        Permission::CEF_PERMISSION_TYPE_LOOPBACK_NETWORK,
        Use::LocalNetwork,
    ),
    (
        Permission::CEF_PERMISSION_TYPE_STORAGE_ACCESS,
        Use::OwnDataInOtherSites,
    ),
    (
        Permission::CEF_PERMISSION_TYPE_TOP_LEVEL_STORAGE_ACCESS,
        Use::OwnDataInOtherSites,
    ),
];

/// How CEF hears the answer.
pub(crate) enum Reply {
    Permission {
        callback: PermissionPromptCallback,
        prompt: u64,
    },
    Media {
        callback: MediaAccessCallback,
        asked: u32,
    },
    Dialog(JsdialogCallback),
    Files(FileDialogCallback),
    Menu(RunContextMenuCallback),
}

impl Reply {
    pub(crate) fn give(self, answer: Answer) {
        match (self, answer) {
            (Self::Permission { callback, .. }, Answer::Yes) => {
                callback.cont(PermissionRequestResult::ACCEPT);
            }
            // Chromium would keep a no for good, and the app has nowhere to take it back.
            (Self::Permission { callback, .. }, _) => {
                callback.cont(PermissionRequestResult::DISMISS)
            }
            (Self::Media { callback, asked }, Answer::Yes) => callback.cont(asked),
            (Self::Media { callback, .. }, _) => callback.cancel(),
            (Self::Dialog(callback), Answer::Yes) => callback.cont(1, None),
            (Self::Dialog(callback), Answer::Text(text)) => {
                callback.cont(1, Some(&text.as_str().into()));
            }
            (Self::Dialog(callback), _) => callback.cont(0, None),
            (Self::Files(callback), Answer::Files(files)) => {
                let mut list = CefStringList::new();
                for file in &files {
                    list.append(file);
                }
                callback.cont(Some(&mut list));
            }
            (Self::Files(callback), _) => callback.cancel(),
            (Self::Menu(callback), Answer::Chosen(id)) => callback.cont(id, EventFlags::default()),
            (Self::Menu(callback), _) => callback.cancel(),
        }
    }
}

impl Outlet {
    fn ask(&self, site: String, question: Question, reply: Reply) {
        self.send(Input::Asks {
            place: self.place,
            site,
            question,
            reply,
        });
    }
}

/// What the bits ask for, or nothing if one of them is unknown.
fn uses(asked: u32, known: impl IntoIterator<Item = (u32, Use)>) -> Option<Vec<Use>> {
    let mut left = asked;
    let mut uses = Vec::new();
    for (bit, wanted) in known {
        if asked & bit != 0 {
            left &= !bit;
            if !uses.contains(&wanted) {
                uses.push(wanted);
            }
        }
    }
    (left == 0 && !uses.is_empty()).then_some(uses)
}

/// The lines of a menu, without those that Chromium hides. It has no menus inside menus.
fn lines(menu: &MenuModel) -> Vec<MenuLine> {
    (0..menu.count())
        .filter(|at| menu.is_visible_at(*at) == 1)
        .map(|at| match menu.type_at(at) {
            MenuItemType::SEPARATOR => MenuLine::Separator,
            _ => MenuLine::Choice {
                id: menu.command_id_at(at),
                name: without_mark(&CefString::from(&menu.label_at(at)).to_string()),
                usable: menu.is_enabled_at(at) == 1,
            },
        })
        .collect()
}

/// A name without the & before the letter that picks it. A real & is there twice.
fn without_mark(name: &str) -> String {
    let parts: Vec<String> = name.split("&&").map(|part| part.replace('&', "")).collect();
    parts.join("&")
}

fn text(from: Option<&CefString>) -> String {
    from.map(CefString::to_string).unwrap_or_default()
}

fn list(from: Option<&mut CefStringList>) -> impl Iterator<Item = String> {
    // Reading a list takes it, and CEF doesn't look at it again.
    from.map(mem::take).into_iter().flatten()
}

wrap_permission_handler! {
    pub(crate) struct PagePermissions { outlet: Outlet }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            origin: Option<&CefString>,
            asked: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            let Some(uses) = uses(asked, MEDIA.map(|(bit, wanted)| (bit as u32, wanted))) else { return 0 };
            self.outlet.ask(site(origin), Question::Use(uses), Reply::Media { callback: callback.clone(), asked });
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt: u64,
            origin: Option<&CefString>,
            asked: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            match uses(asked, PERMISSIONS.map(|(bit, wanted)| (bit as u32, wanted))) {
                Some(uses) => self.outlet.ask(site(origin), Question::Use(uses), Reply::Permission { callback: callback.clone(), prompt }),
                None => callback.cont(PermissionRequestResult::DENY),
            }
            1
        }

        fn on_dismiss_permission_prompt(&self, _browser: Option<&mut Browser>, prompt: u64, _result: PermissionRequestResult) {
            self.outlet.send(Input::PromptGone { place: self.outlet.place, prompt });
        }
    }
}

wrap_jsdialog_handler! {
    pub(crate) struct PageDialogs { outlet: Outlet }

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            origin: Option<&CefString>,
            kind: JsdialogType,
            message: Option<&CefString>,
            suggested: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress: Option<&mut c_int>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            let text = text(message);
            let question = match kind {
                JsdialogType::CONFIRM => Question::Confirm(text),
                JsdialogType::PROMPT => Question::Prompt { text, suggested: self::text(suggested) },
                _ => Question::Alert(text),
            };
            self.outlet.ask(site(origin), question, Reply::Dialog(callback.clone()));
            1
        }

        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _message: Option<&CefString>,
            _reload: c_int,
            callback: Option<&mut JsdialogCallback>,
        ) -> c_int {
            // A page can't keep its user.
            let Some(callback) = callback else { return 0 };
            callback.cont(1, None);
            1
        }

        fn on_reset_dialog_state(&self, _browser: Option<&mut Browser>) {
            self.outlet.send(Input::DialogsGone(self.outlet.place));
        }
    }
}

wrap_dialog_handler! {
    pub(crate) struct PageFiles { outlet: Outlet }

    impl DialogHandler {
        fn on_file_dialog(
            &self,
            browser: Option<&mut Browser>,
            mode: FileDialogMode,
            _title: Option<&CefString>,
            suggested: Option<&CefString>,
            filters: Option<&mut CefStringList>,
            extensions: Option<&mut CefStringList>,
            descriptions: Option<&mut CefStringList>,
            callback: Option<&mut FileDialogCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            if self.outlet.is_for_agents() {
                callback.cancel();
                return 1;
            }
            let pick = match mode {
                FileDialogMode::OPEN_MULTIPLE => Pick::Files,
                FileDialogMode::OPEN_FOLDER => Pick::Folder,
                FileDialogMode::SAVE => Pick::Save(text(suggested)),
                _ => Pick::File,
            };
            let kinds = list(filters).zip(list(extensions)).zip(list(descriptions));
            let kinds = kinds.map(|((filter, extensions), description)| {
                // CEF asks first with only the kinds, and a site can also name an ending itself.
                let known = if extensions.is_empty() && filter.starts_with('.') { &filter } else { &extensions };
                let extensions: Vec<String> = known
                    .split(';')
                    .map(|extension| extension.trim_start_matches('.').to_owned())
                    .filter(|extension| !extension.is_empty())
                    .collect();
                let name = if description.is_empty() { filter } else { description };
                (!extensions.is_empty()).then_some(FileKind { name, extensions })
            });
            self.outlet.send(Input::AsksFiles {
                place: self.outlet.place,
                site: site_of(browser),
                pick,
                // With a kind that has no known endings, only the user can tell which files fit.
                kinds: kinds.collect::<Option<_>>().unwrap_or_default(),
                callback: callback.clone(),
            });
            1
        }
    }
}

wrap_context_menu_handler! {
    pub(crate) struct PageMenus { outlet: Outlet }

    impl ContextMenuHandler {
        /// CEF would open the menu in the wrong place on a desktop that scales.
        fn run_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            menu: Option<&mut MenuModel>,
            callback: Option<&mut RunContextMenuCallback>,
        ) -> c_int {
            let (Some(params), Some(menu), Some(callback)) = (params, menu, callback) else { return 0 };
            self.outlet.send(Input::AsksMenu {
                place: self.outlet.place,
                at: (params.xcoord(), params.ycoord()),
                lines: lines(menu),
                callback: callback.clone(),
            });
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::without_mark;

    #[test]
    fn a_name_has_no_marks_for_keys() {
        for (name, shown) in [("&Back", "Back"), ("Cu&t", "Cut"), ("R&&D &x", "R&D x")] {
            assert_eq!(without_mark(name), shown);
        }
    }
}
