//! Lets a coding agent use web pages in Knui: an MCP server that the agent starts, and that passes what it
//! asks to the app. The app decides what the agent may do.

use std::io::{self, ErrorKind};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Context;
use knui_wire::{Act, Ask, NoElement, PageId, Picture, Reply, Request};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use serde::Deserialize;

/// How long the app may take: more than it gives a page.
const ANSWER: Duration = Duration::from_secs(30);

fn main() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let served = runtime.block_on(async {
        let service = Pages::default()
            .serve(rmcp::transport::stdio())
            .await
            .context("this is an MCP server: an agent has to start it")?;
        service.waiting().await?;
        Ok(())
    });
    // Without the answers that nobody waits for any more.
    runtime.shutdown_background();
    served
}

#[derive(Clone, Default)]
struct Pages {
    /// None until the first request, and after the app closed.
    app: Arc<Mutex<Option<App>>>,
}

#[derive(Deserialize, JsonSchema)]
struct Open {
    /// Starts with http:// or https://.
    url: String,
}

#[derive(Deserialize, JsonSchema)]
struct OfPage {
    /// The number of the page.
    page: u32,
}

#[derive(Deserialize, JsonSchema)]
struct Click {
    /// The number of the page.
    page: u32,
    /// The number of the element, in brackets in what "read" shows.
    element: String,
}

#[derive(Deserialize, JsonSchema)]
struct Type {
    /// The number of the page.
    page: u32,
    /// The number of the field, in brackets in what "read" shows.
    element: String,
    text: String,
    /// Whether to press Enter then, as to send a form.
    #[serde(default)]
    enter: bool,
}

#[tool_router]
impl Pages {
    /// Lists the web pages in Knui that you may use, with their numbers.
    #[tool(annotations(read_only_hint = true))]
    async fn list(&self, context: RequestContext<RoleServer>) -> CallToolResult {
        self.ask(Ask::List, &context).await
    }

    /// Opens an address in a new page of Knui, beside the user's work, and tells its number. The first time for
    /// each site Knui asks the user, and opens nothing before they allow it. These pages have logins of their
    /// own, not those of the user.
    #[tool]
    async fn open(
        &self,
        Parameters(Open { url }): Parameters<Open>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.ask(Ask::Open { url }, &context).await
    }

    /// Closes a page that you opened, with all that is in it. Do so once you no longer need it, as there is only
    /// place for a few.
    #[tool]
    async fn close(
        &self,
        Parameters(OfPage { page }): Parameters<OfPage>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let page = PageId(page);
        self.ask(Ask::Close { page }, &context).await
    }

    /// Reads the text of a page as an outline, with its links, buttons and fields. What can be used has its number
    /// before it, in brackets. The numbers count until the page shows another document.
    #[tool(annotations(read_only_hint = true))]
    async fn read(
        &self,
        Parameters(OfPage { page }): Parameters<OfPage>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.act(page, Ok(Act::Read), &context).await
    }

    /// Takes a picture of what a page shows, also when its tab is behind another one: the page then believes for a
    /// moment that the user sees it. "read" says more about what can be used, and costs less.
    #[tool(annotations(read_only_hint = true))]
    async fn screenshot(
        &self,
        Parameters(OfPage { page }): Parameters<OfPage>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.act(page, Ok(Act::Look), &context).await
    }

    /// Clicks something in a page. It opens no windows or tabs and saves no files: open the address of a link instead.
    #[tool]
    async fn click(
        &self,
        Parameters(Click { page, element }): Parameters<Click>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.act(page, element.parse().map(Act::Click), &context)
            .await
    }

    /// Types text into a field of a page, in place of what is there. In a list, it picks what is called so.
    #[tool(name = "type")]
    async fn type_text(
        &self,
        Parameters(Type {
            page,
            element,
            text,
            enter,
        }): Parameters<Type>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let act = element.parse().map(|into| Act::Type { into, text, enter });
        self.act(page, act, &context).await
    }
}

#[tool_handler(name = "knui")]
impl ServerHandler for Pages {}

impl Pages {
    async fn act(
        &self,
        page: u32,
        act: Result<Act, NoElement>,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let page = PageId(page);
        match act {
            Ok(act) => self.ask(Ask::Act { page, act }, context).await,
            Err(error) => refusal(error.to_string()),
        }
    }

    async fn ask(&self, ask: Ask, context: &RequestContext<RoleServer>) -> CallToolResult {
        // Newer agents say who they are with each request, older ones at the start.
        let client = context.meta.client_info().or_else(|| {
            let peer = context.peer.peer_info()?;
            Some(peer.client_info.clone())
        });
        let agent = client.map(|client| client.title.unwrap_or(client.name));
        let request = Request {
            agent: agent.unwrap_or_default(),
            ask,
        };
        let app = Arc::clone(&self.app);
        // Goes on if the agent no longer waits, so that the next request doesn't get this one's answer.
        let reply = tokio::task::spawn_blocking(move || {
            let mut app = app.lock().unwrap_or_else(PoisonError::into_inner);
            exchange(&mut app, &request)
        });
        match reply.await {
            Ok(Ok(Reply::Done(said))) => CallToolResult::success(vec![ContentBlock::text(said)]),
            Ok(Ok(Reply::Picture {
                said,
                picture: Picture(jpeg),
            })) => CallToolResult::success(vec![
                ContentBlock::text(said),
                ContentBlock::image(jpeg, "image/jpeg"),
            ]),
            Ok(Ok(Reply::Refused(why))) => refusal(why),
            Ok(Err(error)) => refusal(explain(&error)),
            Err(error) => refusal(format!("knui-mcp failed: {error}")),
        }
    }
}

fn refusal(why: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(why)])
}

/// A connection to the app, which ends what the user allowed when it closes.
struct App {
    to: UnixStream,
    replies: Box<dyn Iterator<Item = serde_json::Result<Reply>> + Send>,
}

impl App {
    fn connect() -> io::Result<Self> {
        let to = UnixStream::connect(knui_core::pages_socket())?;
        to.set_read_timeout(Some(ANSWER))?;
        let replies = Box::new(knui_wire::receive(to.try_clone()?));
        Ok(Self { to, replies })
    }

    fn ask(&mut self, request: &Request) -> io::Result<Reply> {
        knui_wire::send(&mut self.to, request)?;
        let reply = self.replies.next();
        Ok(reply.ok_or(ErrorKind::ConnectionReset)??)
    }
}

/// Asks the app, and connects to it first if need be.
fn exchange(app: &mut Option<App>, request: &Request) -> io::Result<Reply> {
    let mut connected = match app.take() {
        Some(connected) => connected,
        None => App::connect()?,
    };
    let reply = connected.ask(request)?;
    *app = Some(connected);
    Ok(reply)
}

/// What an agent should know of this.
fn explain(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            "Knui's window is closed, or it is still the one from before an update. The user has to open Knui, or close and open it.".to_owned()
        }
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof | ErrorKind::InvalidData => {
            "Knui was closed, or is of another version than this server. Try again: if it still fails, the user has to restart Knui. What they allowed before no longer counts.".to_owned()
        }
        ErrorKind::WouldBlock | ErrorKind::TimedOut => {
            "Knui didn't answer. It may be stuck.".to_owned()
        }
        _ => format!("Knui can't be reached: {error}"),
    }
}
