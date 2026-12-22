//! A headless Chrome that a test drives one command at a time (`tests/browser/drive.mjs`, which
//! speaks the DevTools protocol over Node's built-in WebSocket: nothing is installed).
//!
//! A machine with no Chrome or no Node is not a failure: the test says so and returns, unless
//! `FUSENET_REQUIRE_BROWSER` is set, which CI sets so that a runner without them fails the build
//! instead of passing without having looked at a page.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::serve::reserve;

const DRIVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/browser/drive.mjs");

/// The text a phone may show the pages in: its own font, whichever that is, a wide one, and its own
/// with the browser's text a fifth larger. A row keeps its lines in each (`Browser::face`).
pub const FACES: [&str; 3] = ["own", "wide", "large"];

/// What of a phone's page is past its right edge, or cut off by it, other than in a line that scrolls.
const PAST_THE_EDGE: &str = "Array.from(document.querySelectorAll('a, button, summary, select, input, .chip, .entry-headline')) \
    .filter((e) => e.checkVisibility() && !e.closest('.sr-only, .wide, .tabs, .releases > thead')) \
    .filter((e) => { const r = e.getBoundingClientRect(); return r.width > 1 && (r.right > innerWidth + 0.5 || r.left < -0.5); }) \
    .map((e) => e.outerHTML.slice(0, 120))";

fn on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

fn chrome() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FUSENET_CHROME") {
        return Some(PathBuf::from(path));
    }
    on_path(&[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ])
}

/// Node 22 or later, which has `WebSocket` built in.
fn node() -> Option<PathBuf> {
    let path = std::env::var_os("FUSENET_NODE")
        .map(PathBuf::from)
        .or_else(|| on_path(&["node"]))?;
    let out = Command::new(&path).arg("--version").output().ok()?;
    let version = String::from_utf8_lossy(&out.stdout);
    let major: u32 = version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .next()?
        .parse()
        .ok()?;
    (major >= 22).then_some(path)
}

struct Inner {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// A Chrome, and the Node process that drives it.
#[derive(Clone)]
pub struct Browser {
    inner: Arc<Mutex<Inner>>,
    pub version: String,
}

impl Browser {
    /// A browser with a window of `width` by `height`, or `None` when there is none to start.
    pub async fn start(width: u32, height: u32, scheme: &str) -> Option<Self> {
        let (Some(chrome), Some(node)) = (chrome(), node()) else {
            assert!(
                std::env::var_os("FUSENET_REQUIRE_BROWSER").is_none(),
                "FUSENET_REQUIRE_BROWSER is set and there is no Chrome or no Node 22 here"
            );
            eprintln!(
                "SKIP: no Chrome and Node 22 or later to drive it (FUSENET_CHROME, FUSENET_NODE)"
            );
            return None;
        };
        let port = reserve();
        let options = json!({
            "chrome": chrome,
            "port": port.addr.port(),
            "width": width,
            "height": height,
            "scheme": scheme,
        });
        // scripts/ci-local/run.sh preloads a CPUID shim into the test binaries, which what they
        // spawn inherits; a browser is no test binary and does not want it.
        let mut child = Command::new(node)
            .env_remove("LD_PRELOAD")
            .arg(DRIVER)
            .arg(options.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node starts");
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        stdout
            .read_line(&mut line)
            .expect("the driver says it is ready");
        let ready: Value = serde_json::from_str(&line)
            .unwrap_or_else(|_| panic!("the driver did not start Chrome: {line:?}"));
        let version = ready["value"].as_str().unwrap_or("").to_owned();
        drop(port);
        Some(Self {
            inner: Arc::new(Mutex::new(Inner {
                child,
                stdin,
                stdout,
            })),
            version,
        })
    }

    /// Runs one command and gives its answer, or the driver's error.
    pub async fn try_call(&self, command: Value) -> Result<Value, String> {
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let mut inner = inner.lock().unwrap();
            writeln!(inner.stdin, "{command}").map_err(|error| error.to_string())?;
            inner.stdin.flush().map_err(|error| error.to_string())?;
            let mut line = String::new();
            let n = inner
                .stdout
                .read_line(&mut line)
                .map_err(|error| error.to_string())?;
            if n == 0 {
                return Err("the driver ended".to_owned());
            }
            let reply: Value =
                serde_json::from_str(&line).map_err(|error| format!("{error}: {line}"))?;
            if reply["ok"] == true {
                Ok(reply["value"].clone())
            } else {
                Err(reply["error"].as_str().unwrap_or("an error").to_owned())
            }
        })
        .await
        .unwrap()
    }

    pub async fn call(&self, command: Value) -> Value {
        let shown = command.to_string();
        self.try_call(command)
            .await
            .unwrap_or_else(|error| panic!("{shown}: {error}"))
    }

    pub async fn goto(&self, url: &str) {
        self.call(json!({"cmd": "goto", "url": url})).await;
    }

    pub async fn eval(&self, expr: &str) -> Value {
        self.call(json!({"cmd": "eval", "expr": expr})).await
    }

    /// Shows the page that is open in one of `FACES`. The next page is in the machine's font.
    pub async fn face(&self, face: &str) {
        self.call(json!({"cmd": "face", "value": face})).await;
    }

    /// Asserts that every act and state of a phone's page is on the screen, from edge to edge.
    pub async fn assert_on_screen(&self, what: &str) {
        assert_eq!(self.eval(PAST_THE_EDGE).await, json!([]), "{what}");
    }

    /// Waits until `expr` is truthy, and gives its value. Panics with the last value after
    /// `seconds`.
    pub async fn wait_for(&self, expr: &str, seconds: u64) -> Value {
        let asked = json!({"cmd": "waitFor", "expr": expr, "timeoutMs": seconds * 1000});
        match self.try_call(asked).await {
            Ok(value) => value,
            Err(error) => {
                let problems = self.problems().await;
                let page = self.eval("document.body.innerText.slice(0, 600)").await;
                panic!("{error}\nwhat the page reported: {problems}\nthe page says: {page}");
            }
        }
    }

    pub async fn click(&self, selector: &str) {
        self.call(json!({"cmd": "click", "selector": selector}))
            .await;
    }

    /// A real key press (`ArrowDown`, `ArrowUp`, `Home`, `End`, `Escape`, `Tab`, `Enter`).
    pub async fn press(&self, key: &str) {
        self.call(json!({"cmd": "press", "key": key})).await;
    }

    /// Signs the browser in with a session cookie for `base`.
    pub async fn sign_in(&self, base: &str, session: &str) {
        self.call(
            json!({"cmd": "cookie", "name": "fusenet_session", "value": session, "url": base}),
        )
        .await;
    }

    /// Waits for fusenet's confirmation dialog and says yes to it.
    pub async fn confirm(&self) {
        self.answer("yes").await;
    }

    /// Waits for the confirmation dialog and says no to it.
    pub async fn decline(&self) {
        self.answer("no").await;
    }

    /// What the open confirmation dialog asks, once it is open.
    pub async fn question(&self) -> String {
        self.wait_for(
            "document.getElementById('confirm')?.open === true && document.getElementById('confirm-text').textContent",
            10,
        )
        .await
        .as_str()
        .unwrap()
        .to_owned()
    }

    async fn answer(&self, value: &str) {
        self.question().await;
        self.click(&format!("#confirm button[value={value}]")).await;
        self.wait_for("document.getElementById('confirm')?.open !== true", 10)
            .await;
    }

    /// The CSP violations, script errors, console errors and native dialogs since the last call.
    pub async fn problems(&self) -> Value {
        self.call(json!({"cmd": "problems"})).await
    }

    /// Asserts that nothing went wrong in the page since the last call.
    pub async fn assert_clean(&self, what: &str) {
        self.assert_clean_but(what, &[]).await;
    }

    /// The same, except that a console line holding one of `expected` is let by: a page that was
    /// asked to load something that is not there says so, and that is what the test did.
    pub async fn assert_clean_but(&self, what: &str, expected: &[&str]) {
        let problems = self.problems().await;
        let console: Vec<&Value> = problems["console"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|line| {
                !expected
                    .iter()
                    .any(|part| line.as_str().is_some_and(|line| line.contains(part)))
            })
            .collect();
        assert_eq!(console, Vec::<&Value>::new(), "{what}: console: {problems}");
        for kind in ["csp", "errors", "dialogs"] {
            assert_eq!(problems[kind], json!([]), "{what}: {kind}: {problems}");
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock() {
            let _ = writeln!(inner.stdin, "{}", json!({"cmd": "quit"}));
            let _ = inner.stdin.flush();
            let _ = inner.child.wait();
        }
    }
}
