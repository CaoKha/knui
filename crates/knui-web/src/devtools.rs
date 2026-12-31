//! What only Chromium's developer tools can do with a single page. Nothing here opens their window or a port.

use std::collections::HashMap;
use std::ffi::c_int;
use std::sync::{Arc, Mutex, PoisonError};

use cef::*;
use serde_json::{Value, json};

/// Takes what Chromium answers to a call, as JSON, on CEF's UI thread. It is dropped if the call fails, or if the
/// page's process goes away.
type Waiting = Box<dyn FnOnce(&[u8]) + Send>;

/// The developer tools of one page.
pub(crate) struct DevTools {
    host: BrowserHost,
    calls: Arc<Mutex<Calls>>,
    /// While it is kept, the answers are heard.
    _answers: Option<Registration>,
}

#[derive(Default)]
struct Calls {
    /// The number of the newest one.
    last: c_int,
    waiting: HashMap<c_int, Waiting>,
}

impl DevTools {
    pub(crate) fn new(host: BrowserHost) -> Self {
        let calls = Arc::default();
        let answers =
            host.add_dev_tools_message_observer(Some(&mut Answers::new(Arc::clone(&calls))));
        Self {
            host,
            calls,
            _answers: answers,
        }
    }

    /// Calls a method of the protocol. `answered` hears its result, unless it failed.
    ///
    /// Not from CEF's UI thread, so not from `answered` either: Chromium may answer at once there, and the answer
    /// waits for the lock.
    pub(crate) fn call(
        &self,
        method: &str,
        params: &Value,
        answered: impl FnOnce(&[u8]) + Send + 'static,
    ) {
        let params = parse_json(
            Some(&params.to_string().as_str().into()),
            JsonParserOptions::default(),
        );
        let mut params = params.and_then(|params| params.dictionary());
        let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        calls.last += 1;
        let number = calls.last;
        calls.waiting.insert(number, Box::new(answered));
        // Still locked: Chromium gives a number that doesn't go up to another call.
        self.host
            .execute_dev_tools_method(number, Some(&method.into()), params.as_mut());
    }

    /// Ends the script that the page runs. Chromium doesn't end one that hangs by itself any more once
    /// something was called: it takes it for one that a developer holds up. If the page hangs once more, this
    /// does nothing.
    pub(crate) fn end_script(&self) {
        self.call("Runtime.terminateExecution", &json!({}), |_| ());
    }
}

wrap_dev_tools_message_observer! {
    struct Answers { calls: Arc<Mutex<Calls>> }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(&self, _browser: Option<&mut Browser>, number: c_int, success: c_int, result: Option<&[u8]>) {
            let answered = self.calls.lock().unwrap_or_else(PoisonError::into_inner).waiting.remove(&number);
            if success == 1 && let (Some(answered), Some(result)) = (answered, result) {
                answered(result);
            }
        }

        fn on_dev_tools_agent_detached(&self, _browser: Option<&mut Browser>) {
            let gone = std::mem::take(&mut self.calls.lock().unwrap_or_else(PoisonError::into_inner).waiting);
            // The lock is free again by now, as dropping them may run any code.
            drop(gone);
        }
    }
}
