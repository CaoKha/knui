//! Whether a page is light or dark. Only its developer tools can ask and tell a single page.

use knui_wire::Scheme;
use serde::Deserialize;
use serde_json::json;

use crate::devtools::DevTools;

/// The scheme of a page from now on. It outlives the document and its process.
pub(crate) fn choose(page: &DevTools, scheme: Scheme) {
    let value = match scheme {
        Scheme::Light => "light",
        Scheme::Dark => "dark",
    };
    let features = json!([{ "name": "prefers-color-scheme", "value": value }]);
    page.call(
        "Emulation.setEmulatedMedia",
        &json!({ "features": features }),
        |_| (),
    );
}

/// Asks a page for its scheme.
pub(crate) fn ask(page: &DevTools, answered: impl FnOnce(Scheme) + Send + 'static) {
    let expression = "matchMedia('(prefers-color-scheme: dark)').matches";
    page.call(
        "Runtime.evaluate",
        &json!({ "expression": expression }),
        |answer| {
            if let Ok(Answer { result }) = serde_json::from_slice(answer) {
                answered(if result.value {
                    Scheme::Dark
                } else {
                    Scheme::Light
                });
            }
        },
    );
}

#[derive(Deserialize)]
struct Answer {
    result: IsDark,
}

#[derive(Deserialize)]
struct IsDark {
    value: bool,
}
