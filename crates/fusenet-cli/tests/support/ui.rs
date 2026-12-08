//! What the tests of the UI share: a stack with a password, a browser's visit to it (its
//! session and the token its pages carry), and the requests a page sends.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::serve::{Req, fusenet};
use super::stack::{Make, Stack};

pub const PASSWORD: &str = "a good password 42";
pub const HOSTILE: &str = "<img src=x onerror=alert(1)>";
pub const HOSTILE_ESCAPED: &str = "&#60;img src=x onerror=alert(1)&#62;";

/// Sets the UI password of a stack's config, which the running server takes up at once.
pub fn set_password(stack: &Stack) {
    let output = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            stack.serve.config.to_str().unwrap(),
        ],
        Some(&format!("{PASSWORD}\n")),
        &stack.serve.scratch.root,
    );
    assert!(output.status.success());
}

/// A stack with a password, and `extra` lines in `[downloads]`. With `no_server` the jobs wait,
/// which is a queue that holds still.
pub async fn stack(name: &str, no_server: bool, extra: &str) -> Stack {
    let stack = Stack::start(
        name,
        Make {
            files: vec![("a.bin", 300_000)],
            part_size: 100_000,
            no_server,
            downloads: extra.to_owned(),
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    stack
}

/// A browser's visit: the session, and the token its pages carry.
pub struct Visit {
    pub session: String,
    pub token: String,
}

impl Visit {
    pub async fn of(stack: &Stack) -> Self {
        Self::another(stack, "/queue").await
    }

    /// A new session, with the token of the page `page`.
    pub async fn another(stack: &Stack, page: &str) -> Self {
        let login = Req::post("/login")
            .header("Origin", &format!("http://{}", stack.serve.addr))
            .form(&[("password", PASSWORD)]);
        let session = stack.serve.send(&login).await.session_cookie().unwrap();
        let html = stack
            .serve
            .send(&Req::get(page).cookie(&session))
            .await
            .text();
        let at = html.find("X-CSRF-Token&#34;:&#34;").unwrap() + "X-CSRF-Token&#34;:&#34;".len();
        Self {
            token: html[at..at + 64].to_owned(),
            session,
        }
    }

    pub fn get(&self, path: &str) -> Req {
        Req::get(path).cookie(&self.session)
    }

    /// A GET as htmx sends it from the page: what a page that loads its slow part after itself
    /// (Search's results) asks for that part with.
    pub fn htmx_get(&self, path: &str) -> Req {
        self.get(path).header("HX-Request", "true")
    }

    /// What htmx sends from the page: the cookie, the token, the same origin and `HX-Request`.
    pub fn htmx(&self, stack: &Stack, path: &str) -> Req {
        Req::post(path)
            .cookie(&self.session)
            .header("Origin", &format!("http://{}", stack.serve.addr))
            .header("X-CSRF-Token", &self.token)
            .header("HX-Request", "true")
    }
}

/// Follows the Edit limit link of a disk hold on `page` and asserts that it lands on the Keep disk
/// free field of the Downloads page.
pub async fn assert_edit_limit_lands_on_keep_disk_free(stack: &Stack, visit: &Visit, page: &str) {
    let before = page
        .split(">Edit limit")
        .next()
        .filter(|before| before.len() < page.len())
        .unwrap_or_else(|| panic!("no Edit limit: {page}"));
    let link = before.rsplit("href=\"").next().unwrap();
    let link = link.split('"').next().unwrap();
    let (path, field) = link.split_once('#').unwrap();
    assert_eq!(path, "/settings/downloads", "{link}");
    let downloads = stack.serve.send(&visit.get(path)).await.text();
    let target = downloads
        .split(&format!(" id=\"{field}\""))
        .nth(1)
        .unwrap_or_else(|| panic!("nothing on the Downloads page has the id {field}"));
    let target = target.split('>').next().unwrap();
    assert!(
        target.contains("name=\"download_free\""),
        "#{field} is not the Keep disk free field: {target}"
    );
}
