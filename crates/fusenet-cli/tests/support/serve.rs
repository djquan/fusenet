//! A real `fusenet serve` child process, and an HTTP client that can choose the address it
//! connects from, for the tests of the web server's start, auth and limits.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpSocket;

use super::json::Json;
use super::{PATIENCE, Scratch, fusenet_binary, tls};

/// What the server answered.
#[derive(Debug, Clone)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn headers_named(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Json {
        Json::parse(&self.text())
    }

    /// The status line, headers and body, as one string a test can search for a secret.
    pub fn everything(&self) -> String {
        let mut all = format!("{}\n", self.status);
        for (key, value) in &self.headers {
            all.push_str(&format!("{key}: {value}\n"));
        }
        all.push_str(&self.text());
        all
    }

    /// The `fusenet_session` cookie value a `Set-Cookie` gives, if one does.
    pub fn session_cookie(&self) -> Option<String> {
        self.headers_named("set-cookie")
            .into_iter()
            .find_map(|cookie| {
                let value = cookie.strip_prefix("fusenet_session=")?.split(';').next()?;
                (!value.is_empty()).then(|| value.to_owned())
            })
    }
}

/// A request to send.
#[derive(Debug, Clone)]
pub struct Req {
    method: &'static str,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    pub fn get(path: &str) -> Self {
        Self::new("GET", path)
    }

    pub fn post(path: &str) -> Self {
        Self::new("POST", path)
    }

    fn new(method: &'static str, path: &str) -> Self {
        Self {
            method,
            path: path.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// The same request with another method, for one the server must refuse.
    #[must_use]
    pub fn method(mut self, method: &'static str) -> Self {
        self.method = method;
        self
    }

    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub fn host(self, host: &str) -> Self {
        self.header("Host", host)
    }

    #[must_use]
    pub fn cookie(self, token: &str) -> Self {
        self.header("Cookie", &format!("fusenet_session={token}"))
    }

    #[must_use]
    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    /// A urlencoded form body.
    #[must_use]
    pub fn form(self, fields: &[(&str, &str)]) -> Self {
        let body = fields
            .iter()
            .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        self.header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.into_bytes())
    }

    pub fn head(&self, default_host: &str) -> Vec<u8> {
        let mut head = format!("{} {} HTTP/1.1\r\n", self.method, self.path);
        if !self
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("host"))
        {
            head.push_str(&format!("Host: {default_host}\r\n"));
        }
        for (key, value) in &self.headers {
            head.push_str(&format!("{key}: {value}\r\n"));
        }
        head.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            self.body.len()
        ));
        head.into_bytes()
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A socket bound to `source` (any port) and connected to `addr`.
pub async fn connect(addr: SocketAddr, source: Option<IpAddr>) -> tokio::net::TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    socket
        .bind(SocketAddr::new(
            source.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            0,
        ))
        .unwrap();
    socket.connect(addr).await.unwrap()
}

/// Sends `request` from `source` (or the loopback address) and reads the whole answer.
pub async fn send(addr: SocketAddr, source: Option<IpAddr>, request: &Req) -> Resp {
    exchange(connect(addr, source).await, addr, request).await
}

/// Sends `request` from `source` in full and gives the task that reads the answer, so the
/// request is in the server's socket when this returns.
pub async fn sent(
    addr: SocketAddr,
    source: Option<IpAddr>,
    request: &Req,
) -> tokio::task::JoinHandle<Resp> {
    let mut stream = connect(addr, source).await;
    stream
        .write_all(&request.head(&addr.to_string()))
        .await
        .unwrap();
    stream.write_all(&request.body).await.unwrap();
    tokio::spawn(async move {
        let mut raw = Vec::new();
        let _ = stream.read_to_end(&mut raw).await;
        parse(&raw)
    })
}

/// Sends each request on a connection of its own from `source`: every head first, then every
/// body, so the server has the start of each before it can end any. Reads every answer.
pub async fn send_together(
    addr: SocketAddr,
    source: Option<IpAddr>,
    requests: &[Req],
) -> Vec<Resp> {
    let mut streams = Vec::new();
    for request in requests {
        let mut stream = connect(addr, source).await;
        stream
            .write_all(&request.head(&addr.to_string()))
            .await
            .unwrap();
        streams.push(stream);
    }
    let answers: Vec<_> = streams
        .into_iter()
        .zip(requests)
        .map(|(mut stream, request)| {
            let body = request.body.clone();
            tokio::spawn(async move {
                // A server may answer before it has read the body, and close.
                let _ = stream.write_all(&body).await;
                let mut raw = Vec::new();
                tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut raw))
                    .await
                    .expect("the answer did not end")
                    .ok();
                parse(&raw)
            })
        })
        .collect();
    let mut responses = Vec::new();
    for answer in answers {
        responses.push(answer.await.unwrap());
    }
    responses
}

/// Sends `request` over `stream`, which is connected to `addr`, and reads the whole answer.
pub async fn exchange<S>(mut stream: S, addr: SocketAddr, request: &Req) -> Resp
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    stream
        .write_all(&request.head(&addr.to_string()))
        .await
        .unwrap();
    // A server may answer before it has read the body, and close.
    let _ = stream.write_all(&request.body).await;
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut raw))
        .await
        .expect("the answer did not end")
        .ok();
    parse(&raw)
}

pub fn parse(raw: &[u8]) -> Resp {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no complete head in {:?}", String::from_utf8_lossy(raw)));
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    Resp {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

/// A loopback port held for a server from before it starts to the end of the test.
///
/// The socket is bound with `SO_REUSEADDR` and never listens. When the system picks a port, for a
/// bind to port 0 or for a connect, it passes over one in use, so no other socket of any process
/// is given this one; the server's listener sets `SO_REUSEADDR` too, so it can still bind the port
/// and listen. A port found by binding port 0 and closing the socket again was free for anyone
/// until the server bound it, and two servers could end up on one port: one exited with "cannot
/// listen", and its test talked to the other's server.
#[must_use]
pub struct Port {
    pub addr: SocketAddr,
    _held: TcpSocket,
}

pub fn reserve() -> Port {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    // On macOS SO_REUSEADDR allows the listener to bind a more specific address
    // than our reservation, but not the same one. Only the loopback socket listens.
    let host = if cfg!(target_os = "macos") {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    socket.bind(SocketAddr::from((host, 0))).unwrap();
    Port {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port())),
        _held: socket,
    }
}

/// What to start `fusenet serve` with.
#[derive(Default)]
pub struct Opts {
    /// The config file's text, with `{listen}` replaced by the address. `None` leaves the file
    /// missing, so the run is a first run.
    pub config: Option<String>,
    /// Where the file is, under the scratch directory.
    pub config_at: Option<&'static str>,
    /// More arguments after `serve --config <file> --listen <addr>`.
    pub args: Vec<String>,
    /// `-v` flags: 1 is debug, 2 is trace.
    pub verbose: u8,
    pub env: Vec<(String, String)>,
    /// Pass no `--config`, so the path rule finds the file.
    pub no_config_flag: bool,
    /// Set this UI password with `fusenet auth set-password` before the server starts.
    pub password: Option<&'static str>,
    /// The server speaks HTTPS (its config names a certificate), so requests go over TLS and
    /// trust the CA of `fixtures/web/tls`.
    pub tls: bool,
}

/// A running `fusenet serve`.
pub struct Serve {
    child: Option<Child>,
    pub addr: SocketAddr,
    /// The reservation of `addr`, for a server [`Self::start`] made. Restarts use it too.
    _port: Option<Port>,
    pub scratch: Scratch,
    pub config: PathBuf,
    stdout: Lines,
    stderr: Lines,
    /// The threads that read `stdout` and `stderr`. A line the child printed is in `stdout` or
    /// `stderr` only once its thread has read it, which is after the child printed it.
    readers: Vec<JoinHandle<()>>,
    keys: Mutex<std::collections::HashMap<String, String>>,
    opts: Opts,
}

impl Serve {
    /// Starts a server on a [`reserve`]d loopback port and waits until it answers `/ping`.
    pub async fn start(name: &str, opts: Opts) -> Self {
        let scratch = Scratch::new(name);
        let port = reserve();
        let addr = port.addr;
        let config = scratch
            .root
            .join(opts.config_at.unwrap_or("conf/config.toml"));
        if let Some(text) = &opts.config {
            std::fs::create_dir_all(config.parent().unwrap()).unwrap();
            std::fs::write(&config, text.replace("{listen}", &addr.to_string())).unwrap();
            set_mode(&config, 0o600);
        }
        if let Some(password) = opts.password {
            let output = fusenet(
                &["auth", "set-password", "--config", config.to_str().unwrap()],
                Some(&format!("{password}\n")),
                &scratch.root,
            );
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let mut serve = Self::spawn(scratch, addr, config, opts);
        serve._port = Some(port);
        serve.wait_ready().await;
        serve.remember_keys();
        serve
    }

    /// Starts a server and returns without waiting for it, for a start that is meant to fail. The
    /// caller holds the [`Port`] of `addr`, if it has one.
    pub fn spawn(scratch: Scratch, addr: SocketAddr, config: PathBuf, opts: Opts) -> Self {
        let (child, stdout, stderr, readers) = launch(&scratch, addr, &config, &opts);
        Self {
            child: Some(child),
            addr,
            _port: None,
            scratch,
            config,
            stdout,
            stderr,
            readers,
            keys: Mutex::default(),
            opts,
        }
    }

    /// Sets an environment variable for the next start.
    pub fn set_env(&mut self, name: &str, value: &str) {
        self.opts.env.retain(|(key, _)| key != name);
        self.opts.env.push((name.to_owned(), value.to_owned()));
    }

    /// Starts the process again on the same data directory and port, after it has exited.
    pub async fn restart(&mut self) {
        let (child, stdout, stderr, readers) =
            launch(&self.scratch, self.addr, &self.config, &self.opts);
        self.child = Some(child);
        self.stdout = stdout;
        self.stderr = stderr;
        self.readers = readers;
        self.wait_ready().await;
        self.remember_keys();
    }

    fn remember_keys(&self) {
        let mut keys = self.keys.lock().unwrap();
        keys.clear();
        for name in ["api_key", "nzb_key", "feed_key"] {
            if let Some(value) = read_key(&self.config, name) {
                keys.insert(name.to_owned(), value);
            }
        }
    }

    /// Waits until this child says it listens on `addr`, and checks that it answers `/ping`.
    /// Something else that answers on the port is not this server: a process that learned the
    /// port number before it was reserved can still bind it, and then this child cannot.
    pub async fn wait_ready(&mut self) {
        let listening = format!("fusenet_server::serve: listening listen={}", self.addr);
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                self.read_to_end();
                panic!(
                    "fusenet serve exited with {status} before it listened\nstdout:\n{}\nstderr:\n{}",
                    self.stdout_text(),
                    self.stderr_text()
                );
            }
            if self
                .stderr
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.ends_with(&listening))
            {
                break;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "fusenet serve did not listen\nstderr:\n{}",
                self.stderr_text()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let ping = self.get("/ping").await;
        assert_eq!(ping.status, 200, "{}", ping.text());
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    /// The directory the config file is in, which is the data directory unless the file says
    /// otherwise.
    pub fn data_dir(&self) -> PathBuf {
        self.config.parent().unwrap().to_owned()
    }

    /// What the reader thread has taken in so far: all of it once [`Self::exit_status`] has
    /// returned, but maybe not the latest line while the child runs. [`Self::stdout_line`] waits
    /// for a line.
    pub fn stdout_text(&self) -> String {
        self.stdout.lock().unwrap().join("\n")
    }

    /// As [`Self::stdout_text`], for stderr.
    pub fn stderr_text(&self) -> String {
        self.stderr.lock().unwrap().join("\n")
    }

    /// The log file of the data directory.
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.data_dir().join("logs/fusenet.log")).unwrap_or_default()
    }

    /// The setup token the server printed, waiting for it if needed.
    pub async fn token(&self) -> String {
        self.stdout_line("the setup token", |line| {
            line.strip_prefix("fusenet: setup token: ")
                .map(str::to_owned)
        })
        .await
    }

    /// The first line on stdout that `pick` takes, waiting for the reader thread to deliver it.
    pub async fn stdout_line<T>(&self, what: &str, pick: impl Fn(&str) -> Option<T>) -> T {
        let started = Instant::now();
        loop {
            if let Some(found) = self.stdout.lock().unwrap().iter().find_map(|l| pick(l)) {
                return found;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "no {what} on stdout:\n{}",
                self.stdout_text()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits for the reader threads to take in everything the exited child printed.
    fn read_to_end(&mut self) {
        for reader in self.readers.drain(..) {
            reader.join().unwrap();
        }
    }

    /// A key as it was when the server started (`remember_keys`), else read from `config.toml`
    /// or `secrets.toml` now.
    pub fn key(&self, name: &str) -> String {
        if let Some(key) = self.keys.lock().unwrap().get(name) {
            return key.clone();
        }
        read_key(&self.config, name)
            .unwrap_or_else(|| panic!("no {name} in the config or secrets file"))
    }

    /// Reads the keys from the files again, after a command changed one.
    pub fn forget_keys(&self) {
        self.remember_keys();
    }

    pub async fn send(&self, request: &Req) -> Resp {
        self.send_as(None, request).await
    }

    pub async fn send_from(&self, source: &str, request: &Req) -> Resp {
        self.send_as(Some(source.parse().unwrap()), request).await
    }

    async fn send_as(&self, source: Option<IpAddr>, request: &Req) -> Resp {
        if self.opts.tls {
            tls::send(self.addr, source, request).await
        } else {
            send(self.addr, source, request).await
        }
    }

    pub async fn get(&self, path: &str) -> Resp {
        self.send(&Req::get(path)).await
    }

    /// `/native/v1/status` with the full key.
    pub async fn status(&self) -> Json {
        let request = Req::get("/native/v1/status").header("X-Api-Key", &self.key("api_key"));
        let response = self.send(&request).await;
        assert_eq!(response.status, 200, "{}", response.text());
        response.json()
    }

    /// Asks the process to reload, with the full key.
    pub async fn reload(&self) -> Resp {
        let request = Req::post("/native/v1/reload").header("X-Api-Key", &self.key("api_key"));
        self.send(&request).await
    }

    pub fn signal(&self, name: &str) {
        let status = Command::new("kill")
            .arg(format!("-{name}"))
            .arg(self.pid().to_string())
            .status()
            .unwrap();
        assert!(status.success(), "kill -{name} {}", self.pid());
    }

    /// Waits for the process to exit, and says how.
    pub async fn exit_status(&mut self) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                self.read_to_end();
                return status;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "fusenet serve did not exit\nstderr:\n{}",
                self.stderr_text()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// SIGTERM, and the exit status.
    pub async fn stop(&mut self) -> ExitStatus {
        self.signal("TERM");
        self.exit_status().await
    }

    /// SIGKILL, as a crash or a power cut leaves the process.
    pub async fn kill(&mut self) {
        self.child.as_mut().unwrap().kill().unwrap();
        self.exit_status().await;
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A secret key from a config file, else the `secrets.toml` beside it.
fn read_key(config: &Path, name: &str) -> Option<String> {
    for file in [config.to_owned(), config.parent()?.join("secrets.toml")] {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        if let Some(value) = text.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == name).then(|| value.trim().trim_matches('"').to_owned())
        }) {
            return Some(value);
        }
    }
    None
}

type Lines = Arc<Mutex<Vec<String>>>;

fn launch(
    scratch: &Scratch,
    addr: SocketAddr,
    config: &Path,
    opts: &Opts,
) -> (Child, Lines, Lines, Vec<JoinHandle<()>>) {
    let mut command = Command::new(fusenet_binary());
    command.arg("serve");
    if !opts.no_config_flag {
        command.arg("--config").arg(config);
    }
    command.arg("--listen").arg(addr.to_string());
    command.args(&opts.args);
    for _ in 0..opts.verbose {
        command.arg("-v");
    }
    command
        .env_remove("FUSENET_CONFIG")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &scratch.root)
        .envs(opts.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let (stdout, out_reader) = collect(child.stdout.take().unwrap());
    let (stderr, err_reader) = collect(child.stderr.take().unwrap());
    (child, stdout, stderr, vec![out_reader, err_reader])
}

fn collect(stream: impl std::io::Read + Send + 'static) -> (Lines, JoinHandle<()>) {
    let lines = Lines::default();
    let sink = Arc::clone(&lines);
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            sink.lock().unwrap().push(line);
        }
    });
    (lines, reader)
}

pub fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

pub fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Runs `fusenet <args>` to the end, with `stdin` as its standard input.
pub fn fusenet(args: &[&str], stdin: Option<&str>, home: &Path) -> Output {
    let mut command = Command::new(fusenet_binary());
    command
        .args(args)
        .env_remove("FUSENET_CONFIG")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    if let Some(text) = stdin {
        input.write_all(text.as_bytes()).unwrap();
    }
    drop(input);
    child.wait_with_output().unwrap()
}

/// A config file's text for the tests: the listen address, and `extra` after it.
pub fn config_text(extra: &str) -> String {
    format!("[web]\nlisten = \"{{listen}}\"\n{extra}")
}

/// Whether this process runs as root, who is not refused by a directory's mode.
pub fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
}
