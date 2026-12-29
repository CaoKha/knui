//! Whether a page is light or dark, over the protocol of Chromium's developer tools: only there can a
//! single page be asked and told.

use std::ffi::c_int;
use std::sync::mpsc::SyncSender;

use cef::*;
use knui_wire::{Event, PageId, Scheme};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Input;

/// The scheme of a page from now on. It outlives the document and its process.
pub(crate) fn choose(host: &BrowserHost, scheme: Scheme) {
    let value = match scheme {
        Scheme::Light => "light",
        Scheme::Dark => "dark",
    };
    let features = json!([{ "name": "prefers-color-scheme", "value": value }]);
    call(
        host,
        "Emulation.setEmulatedMedia",
        &json!({ "features": features }),
    );
}

/// Asks a page for its scheme, which [`listen`] then reports.
pub(crate) fn ask(host: &BrowserHost) {
    let expression = "matchMedia('(prefers-color-scheme: dark)').matches";
    call(
        host,
        "Runtime.evaluate",
        &json!({ "expression": expression }),
    );
}

/// Reports what the page answers to [`ask`], until the registration is dropped.
pub(crate) fn listen(
    host: &BrowserHost,
    page: PageId,
    inputs: SyncSender<Input>,
) -> Option<Registration> {
    host.add_dev_tools_message_observer(Some(&mut Answers::new(page, inputs)))
}

/// Ends the script that a page runs. Chromium doesn't close one that hangs by itself any more after
/// [`ask`]: it takes it for one that a developer holds up.
pub(crate) fn end_script(host: &BrowserHost) {
    call(host, "Runtime.terminateExecution", &json!({}));
}

fn call(host: &BrowserHost, method: &str, params: &Value) {
    let params = parse_json(
        Some(&params.to_string().as_str().into()),
        JsonParserOptions::default(),
    );
    let mut params = params.and_then(|params| params.dictionary());
    // 0: CEF numbers it.
    host.execute_dev_tools_method(0, Some(&method.into()), params.as_mut());
}

/// What the page says to [`ask`]. The answer to [`choose`] is empty.
#[derive(Deserialize)]
struct Answer {
    result: IsDark,
}

#[derive(Deserialize)]
struct IsDark {
    value: bool,
}

wrap_dev_tools_message_observer! {
    struct Answers { page: PageId, inputs: SyncSender<Input> }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(&self, _browser: Option<&mut Browser>, _id: c_int, _success: c_int, result: Option<&[u8]>) {
            if let Some(Ok(Answer { result })) = result.map(serde_json::from_slice) {
                let scheme = if result.value { Scheme::Dark } else { Scheme::Light };
                // It fails only while the engine stops, and then nobody needs the message.
                let _ = self.inputs.send(Input::Event(Event::Scheme { page: self.page, scheme }));
            }
        }
    }
}
