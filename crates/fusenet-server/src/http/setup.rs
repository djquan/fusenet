//! `/setup`: the first-run page (HP8, "First run"). While no password is set it is the only way in
//! to the UI, and the setup token printed at start is the only thing that lets it set one.
//!
//! The page takes the token, a password, one news server (which it can test first) and the two
//! folders. Saving writes them through the config writer, which builds the engine without a
//! restart, and signs the user in.
//!
//! **Test the news server** posts the whole form, and the answer is what the test found. With
//! htmx (the page loads it from `/static`) the answer is that piece alone, swapped in beside the
//! form, so nothing the person typed is replaced. With no script it is the whole page again, which
//! cannot hold the token or a password (the page never prints one), and says so.

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};
use fusenet_config::{ConfigFile, MASK, Secret, WebSecret, WriteError};
use sha2::{Digest, Sha256};

use super::auth::{ct_eq, password, session};
use super::ctx::{Ctx, field};
use super::pages::{self, SetupError, SetupForm};
use super::reply;
use super::ui::Chrome;
use crate::app::AppState;
use crate::domain::Timestamp;
use crate::server_status::{self, Probe, Problem, Target};
use crate::settings::Dirs;
use crate::store::MetaKey;

/// How many connections the news server of the form starts with.
const DEFAULT_CONNECTIONS: u16 = 10;

/// The hash of a setup token, as `meta.setup_token_hash` holds it.
pub fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.trim().as_bytes()).into()
}

/// A new setup token: 128 random bits as 32 hex characters.
pub fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(password::hex(&bytes))
}

/// What the form asks for, read and checked. A form with `errors` is not to be saved.
struct Submitted {
    form: SetupForm,
    errors: Vec<SetupError>,
    password: String,
    server: Option<NewServer>,
    work_dir: PathBuf,
    complete_dir: PathBuf,
}

struct NewServer {
    host: String,
    port: u16,
    tls: bool,
    connections: u16,
    username: Option<String>,
    password: Option<String>,
}

impl NewServer {
    fn login(&self) -> Option<(String, String)> {
        self.username.clone().zip(self.password.clone())
    }
}

pub async fn handle(mut ctx: Ctx) -> Response<Body> {
    if ctx.snap.password_set() {
        return reply::redirect(&ctx.at("/"));
    }
    if let Some(refused) = ctx.refuse_host() {
        return refused;
    }
    let action = ctx.at("/setup");
    if !ctx.is_post() {
        let dirs = &ctx.snap.dirs;
        let form = SetupForm {
            server_connections: DEFAULT_CONNECTIONS.to_string(),
            server_tls: true,
            work_dir: dirs.work.display().to_string(),
            complete_dir: dirs.complete.display().to_string(),
            ..SetupForm::default()
        };
        return reply::html(
            StatusCode::OK,
            pages::setup(&Chrome::first_run(&ctx), &action, &[], None, &form),
        );
    }
    if !ctx.same_origin() {
        return Ctx::refuse_origin();
    }
    let attempt = match ctx.app.login_try(
        ctx.client.ip,
        "a setup-token try that ended before its token was checked failed",
    ) {
        Ok(attempt) => attempt,
        Err(wait) if in_place(&ctx) => {
            let said = [SetupError::page(
                "Too many failed attempts. Wait a minute and try again.",
            )];
            let piece = reply::html(StatusCode::OK, pages::setup_result(&said, None));
            return Ctx::retry_after(piece, wait);
        }
        Err(wait) => return Ctx::too_many(wait),
    };
    let fields = match ctx.form().await {
        Ok(fields) => fields,
        Err(response) => return response,
    };
    let offered = field(&fields, "setup_token");
    if !token_is_right(&ctx.app, offered).await {
        attempt.failed("a wrong setup token was tried");
        let errors = [SetupError::on(
            "setup_token",
            if offered.trim().is_empty() {
                "Enter the setup token fusenet printed when it started."
            } else {
                "That is not the setup token. It is the 32 characters fusenet printed when it started."
            },
        )];
        return stay(
            &ctx,
            &action,
            StatusCode::FORBIDDEN,
            &errors,
            None,
            &form_of(&fields),
        );
    }
    attempt.succeeded();
    let typed = field(&fields, "server_password");
    let news_password = if typed == MASK {
        ctx.app.stashed_news_password().unwrap_or_default()
    } else {
        typed.to_owned()
    };
    let asked = if field(&fields, "action") == "test" {
        Asked::Test
    } else {
        Asked::Save
    };
    let submitted = read(&fields, &news_password, typed == MASK, asked);
    if !submitted.errors.is_empty() {
        return stay(
            &ctx,
            &action,
            StatusCode::BAD_REQUEST,
            &submitted.errors,
            None,
            &submitted.form,
        );
    }
    if asked == Asked::Test {
        let found = test_server(submitted.server.as_ref()).await;
        let form = submitted.form.masked(&ctx, &news_password);
        let login = submitted.server.as_ref().and_then(NewServer::login);
        if let Some(needed) = found.login_needed(login.as_ref()) {
            let errors = [SetupError::on("server_username", needed)];
            return stay(&ctx, &action, StatusCode::OK, &errors, None, &form);
        }
        return stay(&ctx, &action, StatusCode::OK, &[], Some(&found), &form);
    }
    save(ctx, submitted, &action).await
}

/// What the button that sent the form asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// Test connection: only the news server's fields are read.
    Test,
    /// Save and start: every field is.
    Save,
}

/// Whether htmx sent the request, which wants the piece that changes and not a page.
fn in_place(ctx: &Ctx) -> bool {
    ctx.header("hx-request") == Some("true")
}

/// The answer to a post that stays on the page: the page again, or with htmx the piece that goes
/// beside the form. The piece is a 200, because htmx swaps nothing else.
fn stay(
    ctx: &Ctx,
    action: &str,
    status: StatusCode,
    errors: &[SetupError],
    tested: Option<&Probe>,
    form: &SetupForm,
) -> Response<Body> {
    if in_place(ctx) {
        reply::html(StatusCode::OK, pages::setup_result(errors, tested))
    } else {
        reply::html(
            status,
            pages::setup(&Chrome::first_run(ctx), action, errors, tested, form),
        )
    }
}

async fn token_is_right(app: &AppState, offered: &str) -> bool {
    let Ok(Some(stored)) = app.store().meta(MetaKey::SetupTokenHash).await else {
        return false;
    };
    ct_eq(&token_hash(offered), &stored)
}

fn form_of(fields: &[(String, String)]) -> SetupForm {
    SetupForm {
        setup_token: field(fields, "setup_token").trim().to_owned(),
        password: field(fields, "password").to_owned(),
        confirm: field(fields, "confirm").to_owned(),
        server_host: field(fields, "server_host").trim().to_owned(),
        server_port: field(fields, "server_port").trim().to_owned(),
        server_tls: field(fields, "server_tls") == "on",
        server_username: field(fields, "server_username").to_owned(),
        server_password: field(fields, "server_password").to_owned(),
        server_connections: field(fields, "server_connections").trim().to_owned(),
        work_dir: field(fields, "work_dir").trim().to_owned(),
        complete_dir: field(fields, "complete_dir").trim().to_owned(),
    }
}

impl SetupForm {
    /// The form of an answer that refuses nothing: the news server's password is kept here and
    /// comes back as the mask, and fusenet's own does not come back.
    fn masked(self, ctx: &Ctx, news_password: &str) -> Self {
        let kept = (!news_password.is_empty()).then(|| news_password.to_owned());
        let server_password = kept.as_ref().map_or_else(String::new, |_| MASK.to_owned());
        ctx.app.stash_news_password(kept);
        Self {
            password: String::new(),
            confirm: String::new(),
            server_password,
            ..self
        }
    }
}

/// Reads and checks the fields, and reports every mistake at once. `news_password` is the one the
/// form holds or the mask stood for; `masked` says the form sent the mask. A test reads the news
/// server's fields only.
fn read(fields: &[(String, String)], news_password: &str, masked: bool, asked: Asked) -> Submitted {
    let mut form = form_of(fields);
    let mut errors = Vec::new();
    let new_password = field(fields, "password");
    if asked == Asked::Save {
        if let Err(message) = password::check_new_sentence(new_password) {
            errors.push(SetupError::on("password", message));
        }
        if new_password != field(fields, "confirm") {
            errors.push(SetupError::on(
                "confirm",
                "The two passwords are not the same.",
            ));
        }
    }
    if masked && news_password.is_empty() {
        form.server_password = String::new();
        errors.push(SetupError::on(
            "server_password",
            "Type the news server's password again.",
        ));
    }
    let server = if form.server_host.is_empty() {
        None
    } else {
        match server_of(&form, news_password) {
            Ok(server) => Some(server),
            Err(mistakes) => {
                errors.extend(mistakes);
                None
            }
        }
    };
    let folder = |text: &str, name: &'static str, what: &str, errors: &mut Vec<SetupError>| {
        if asked == Asked::Test {
            return PathBuf::new();
        }
        if text.is_empty() {
            errors.push(SetupError::on(name, format!("Choose a folder for {what}.")));
            return PathBuf::new();
        }
        let path = PathBuf::from(text);
        if !path.is_absolute() {
            errors.push(SetupError::on(
                name,
                "Give a full path, such as /downloads/complete.",
            ));
        }
        path
    };
    let work_dir = folder(
        &form.work_dir,
        "work_dir",
        "downloads in progress",
        &mut errors,
    );
    let complete_dir = folder(
        &form.complete_dir,
        "complete_dir",
        "finished downloads",
        &mut errors,
    );
    Submitted {
        password: new_password.to_owned(),
        server,
        work_dir,
        complete_dir,
        form,
        errors,
    }
}

/// The news server of the form, or every mistake in its fields.
fn server_of(form: &SetupForm, password: &str) -> Result<NewServer, Vec<SetupError>> {
    let mut errors = Vec::new();
    if form
        .server_host
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        errors.push(SetupError::on(
            "server_host",
            "The news server's host is not a name or an address.",
        ));
    }
    let port = if form.server_port.is_empty() {
        if form.server_tls { 563 } else { 119 }
    } else {
        let port = form.server_port.parse::<u16>().unwrap_or(0);
        if port == 0 {
            errors.push(SetupError::on(
                "server_port",
                "The news server's port is not a number from 1 to 65535.",
            ));
        }
        port
    };
    let connections = if form.server_connections.is_empty() {
        DEFAULT_CONNECTIONS
    } else {
        let connections = form.server_connections.parse::<u16>().unwrap_or(0);
        if connections == 0 {
            errors.push(SetupError::on(
                "server_connections",
                "Connections is a whole number, 1 or more.",
            ));
        }
        connections
    };
    let username = Some(form.server_username.clone()).filter(|name| !name.is_empty());
    let password = Some(password.to_owned()).filter(|password| !password.is_empty());
    if username.is_some() != password.is_some() {
        errors.push(SetupError::on(
            if username.is_none() {
                "server_username"
            } else {
                "server_password"
            },
            "Give the news server's user name and password, or neither.",
        ));
    } else if username
        .iter()
        .chain(&password)
        .any(|text| text.chars().any(char::is_control))
    {
        errors.push(SetupError::on(
            "server_username",
            "The news server's user name and password cannot hold a control character.",
        ));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(NewServer {
        host: form.server_host.clone(),
        port,
        tls: form.server_tls,
        connections,
        username,
        password,
    })
}

/// Connects and logs in to the server, as the Servers page's Test does, and says what happened.
async fn test_server(server: Option<&NewServer>) -> Probe {
    let Some(server) = server else {
        return Probe::Failed(Problem {
            text: "There is no news server to test.".to_owned(),
            next: "Fill in its host first.".to_owned(),
            detail: String::new(),
            login: false,
            lockout: false,
        });
    };
    server_status::probe(&Target {
        host: server.host.clone(),
        port: server.port,
        tls: server.tls,
        login: server.login(),
    })
    .await
}

async fn save(ctx: Ctx, submitted: Submitted, action: &str) -> Response<Body> {
    let Submitted {
        form,
        errors: _,
        password: new_password,
        server,
        work_dir,
        complete_dir,
    } = submitted;
    let chrome = Chrome::first_run(&ctx);
    let problem = |errors: Vec<SetupError>, status| {
        reply::html(status, pages::setup(&chrome, action, &errors, None, &form))
    };
    let (work, complete) = (work_dir.clone(), complete_dir.clone());
    let made = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&work)
            .map_err(|error| format!("Cannot make {}: {error}", work.display()))?;
        std::fs::create_dir_all(&complete)
            .map_err(|error| format!("Cannot make {}: {error}", complete.display()))
    })
    .await;
    match made {
        Ok(Ok(())) => {}
        Ok(Err(message)) => {
            return problem(vec![SetupError::page(message)], StatusCode::BAD_REQUEST);
        }
        Err(_) => {
            return problem(
                vec![SetupError::page("The folders could not be made.")],
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    }
    let hash = match ctx.app.hasher().hash(new_password).await {
        Ok(hash) => hash,
        Err(error) => {
            tracing::error!(%error, "could not hash the password");
            return problem(
                vec![SetupError::page("The password could not be hashed.")],
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    let written = ctx
        .app
        .writer()
        .run(move |file| {
            // A settings file that cannot be replaced (a read-only directory, a single file
            // mounted into a container) still lets the password in: the hash goes to
            // secrets.toml. The server and the folders then have to be written by hand.
            let folders = Folders::changed(file, &work_dir, &complete_dir);
            let unsaved = match file.edit(|document| apply(document, server.as_ref(), &folders)) {
                Ok(()) => None,
                Err(
                    error @ (WriteError::DirNotWritable { .. } | WriteError::MountPoint { .. }),
                ) => Some(error.to_string()),
                Err(error) => return Err(error),
            };
            file.store_secrets(vec![(WebSecret::PasswordHash, Secret::new(hash))])?;
            Ok(unsaved)
        })
        .await;
    match written {
        Ok(None) => {}
        Ok(Some(reason)) => {
            let text = format!("setup saved the password only: {reason}");
            tracing::warn!("{text}");
            if let Err(error) = ctx
                .app
                .store()
                .add_warning(Timestamp::now(), "setup", &text)
                .await
            {
                tracing::warn!(%error, "could not write a warning row");
            }
        }
        Err(error) => {
            tracing::warn!(%error, "setup could not save the settings");
            return problem(
                vec![SetupError::page(format!(
                    "The settings could not be saved: {error}"
                ))],
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    }
    if let Err(error) = ctx.app.store().delete_meta(MetaKey::SetupTokenHash).await {
        tracing::warn!(%error, "could not delete the setup token's hash");
    }
    ctx.app.stash_news_password(None);
    tracing::info!("setup is done: the password is set");
    match ctx
        .app
        .begin_session(ctx.app.snapshot().credentials_digest())
        .await
    {
        Ok(token) => reply::with_cookie(
            reply::redirect(&ctx.at("/")),
            &session::set_cookie(&token, ctx.cookie_path(), ctx.secure()),
        ),
        Err(_) => reply::redirect(&ctx.at("/login")),
    }
}

/// Writes `work_dir`, a key of the file's top, under the comment that opens the file: that
/// comment is held by the first table, and a key put before the table would land above it.
fn put_work_dir(document: &mut DocumentMut, dir: &Path) {
    let header = if document.contains_key("work_dir") {
        None
    } else {
        document.iter_mut().find_map(|(_, item)| {
            let table = match item {
                Item::Table(table) => Some(table),
                Item::ArrayOfTables(tables) => tables.iter_mut().next(),
                _ => None,
            }?;
            let prefix = table.decor().prefix()?.as_str()?.to_owned();
            table.decor_mut().set_prefix("\n");
            Some(prefix)
        })
    };
    document["work_dir"] = value(dir.display().to_string());
    if let Some(header) = header
        && let Some(mut key) = document.as_table_mut().key_mut("work_dir")
    {
        key.leaf_decor_mut().set_prefix(header);
    }
}

/// The folders a save writes: each one the file does not name, or names as another folder than
/// the form's. A folder the file already names as the form shows it is left as written.
#[derive(Default)]
struct Folders {
    work: Option<PathBuf>,
    complete: Option<PathBuf>,
}

impl Folders {
    fn changed(file: &ConfigFile, work: &Path, complete: &Path) -> Self {
        let now = Dirs::read(file);
        let downloads = &file.settings().downloads;
        Self {
            work: (file.settings().work_dir.is_none() || now.work != work).then(|| work.to_owned()),
            complete: (downloads.complete_dir.is_none() || now.complete != complete)
                .then(|| complete.to_owned()),
        }
    }
}

/// Writes the setup's choices into the settings document: the folders that changed, and the news
/// server. A server on the same host and port as one in the file is updated rather than added
/// again, so saving twice leaves one.
fn apply(document: &mut DocumentMut, server: Option<&NewServer>, folders: &Folders) {
    if let Some(work) = &folders.work {
        put_work_dir(document, work);
    }
    if let Some(complete) = &folders.complete {
        let downloads = document
            .entry("downloads")
            .or_insert_with(|| Item::Table(Table::new()));
        if let Some(downloads) = downloads.as_table_like_mut() {
            downloads.insert("complete_dir", value(complete.display().to_string()));
        }
    }
    let Some(server) = server else {
        return;
    };
    let servers = document
        .entry("server")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    let Some(servers) = servers.as_array_of_tables_mut() else {
        return;
    };
    let same = |table: &Table| {
        table.get("host").and_then(Item::as_str) == Some(server.host.as_str())
            && table
                .get("port")
                .and_then(Item::as_integer)
                .is_none_or(|port| port == i64::from(server.port))
    };
    let position = (0..servers.len()).find(|n| servers.get(*n).is_some_and(same));
    let mut table = position
        .and_then(|n| servers.get(n).cloned())
        .unwrap_or_default();
    table["host"] = value(server.host.as_str());
    table["port"] = value(i64::from(server.port));
    table["tls"] = value(server.tls);
    if position.is_none() {
        table["connections"] = value(i64::from(server.connections));
    }
    table.remove("username");
    table.remove("password");
    table.remove("password_env");
    table.remove("password_file");
    if let (Some(user), Some(password)) = (&server.username, &server.password) {
        table["username"] = value(user.as_str());
        table["password"] = value(password.as_str());
    }
    match position {
        Some(n) => {
            if let Some(slot) = servers.get_mut(n) {
                *slot = table;
            }
        }
        None => servers.push(table),
    }
}

#[cfg(test)]
mod tests {
    use fusenet_config::Settings;

    use super::*;

    fn fields(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn good() -> Vec<(&'static str, &'static str)> {
        vec![
            ("password", "long enough"),
            ("confirm", "long enough"),
            ("server_host", "news.example.com"),
            ("server_port", "563"),
            ("server_tls", "on"),
            ("server_username", "u"),
            ("server_password", "p"),
            ("work_dir", "/data/incomplete"),
            ("complete_dir", "/data/complete"),
        ]
    }

    fn read_all(fields: &[(String, String)]) -> Submitted {
        let password = field(fields, "server_password").to_owned();
        read(fields, &password, false, Asked::Save)
    }

    fn problems(pairs: &[(&str, &str)]) -> Vec<String> {
        read_all(&fields(pairs))
            .errors
            .into_iter()
            .map(|error| error.message)
            .collect()
    }

    fn with(change: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        let mut pairs = good();
        for (key, value) in change {
            pairs.retain(|(k, _)| k != key);
            pairs.push((key, value));
        }
        pairs
    }

    #[test]
    fn a_complete_form_is_read_as_given_with_the_port_a_number() {
        let submitted = read_all(&fields(&good()));
        assert_eq!(submitted.errors, Vec::<SetupError>::new());
        let server = submitted.server.unwrap();
        assert_eq!(
            (server.host.as_str(), server.port, server.tls),
            ("news.example.com", 563, true)
        );
        assert_eq!(server.username.as_deref(), Some("u"));
        assert_eq!(submitted.work_dir, PathBuf::from("/data/incomplete"));
        assert_eq!(submitted.password, "long enough");
    }

    #[test]
    fn a_form_with_no_server_host_saves_no_server() {
        let submitted = read_all(&fields(&with(&[("server_host", "")])));
        assert!(submitted.errors.is_empty());
        assert!(submitted.server.is_none());
    }

    #[test]
    fn the_port_defaults_to_the_one_the_tls_choice_implies() {
        let tls = read_all(&fields(&with(&[("server_port", "")])));
        assert_eq!(tls.server.unwrap().port, 563);
        let mut plain = with(&[("server_port", "")]);
        plain.retain(|(k, _)| *k != "server_tls");
        let plain = read_all(&fields(&plain));
        assert_eq!(plain.server.unwrap().port, 119);
    }

    #[test]
    fn each_mistake_in_the_form_is_named() {
        for (change, expected) in [
            (
                vec![("password", "short"), ("confirm", "short")],
                "at least 8",
            ),
            (vec![("confirm", "different one")], "not the same"),
            (vec![("server_port", "0")], "port"),
            (vec![("server_port", "70000")], "port"),
            (vec![("server_port", "abc")], "port"),
            (vec![("server_password", "")], "or neither"),
            (vec![("server_username", "")], "or neither"),
            (vec![("server_host", "has space.com")], "host"),
            (vec![("work_dir", "")], "downloads in progress"),
            (vec![("complete_dir", "")], "finished downloads"),
        ] {
            let found = problems(&with(&change));
            assert!(
                found.iter().any(|message| message.contains(expected)),
                "{change:?}: {found:?}"
            );
        }
    }

    #[test]
    fn a_bad_port_and_bad_connections_are_both_named_and_a_relative_folder_is_refused() {
        let found = problems(&with(&[
            ("server_port", "abc"),
            ("server_connections", "0"),
            ("complete_dir", "relative/dir"),
        ]));
        assert!(found.iter().any(|m| m.contains("port")), "{found:?}");
        assert!(found.iter().any(|m| m.contains("Connections")), "{found:?}");
        assert!(found.iter().any(|m| m.contains("full path")), "{found:?}");
    }

    #[test]
    fn a_test_reads_the_news_server_and_nothing_else() {
        let pairs = with(&[("password", ""), ("confirm", ""), ("work_dir", "")]);
        let password = "p";
        let submitted = read(&fields(&pairs), password, false, Asked::Test);
        assert_eq!(submitted.errors, Vec::<SetupError>::new());
        assert!(submitted.server.is_some());
    }

    #[test]
    fn a_wrong_form_comes_back_with_what_was_typed_except_the_passwords() {
        let form = read_all(&fields(&with(&[("confirm", "nope")]))).form;
        assert_eq!(form.server_host, "news.example.com");
        assert_eq!(form.work_dir, "/data/incomplete");
        assert!(form.server_tls);
    }

    fn applied(text: &str, server: Option<&NewServer>) -> Settings {
        let mut document: DocumentMut = text.parse().unwrap();
        let folders = Folders {
            work: Some(PathBuf::from("/w")),
            complete: Some(PathBuf::from("/c")),
        };
        apply(&mut document, server, &folders);
        Settings::parse(&document.to_string()).unwrap()
    }

    fn server(host: &str, port: u16) -> NewServer {
        NewServer {
            host: host.into(),
            port,
            tls: true,
            connections: 10,
            username: Some("u".into()),
            password: Some("p".into()),
        }
    }

    #[test]
    fn the_folders_and_the_server_go_where_fusenet_download_reads_them() {
        let settings = applied(
            "[web]\nlisten = \"0.0.0.0:7272\"\n",
            Some(&server("news.example.com", 563)),
        );
        assert_eq!(settings.work_dir, Some(PathBuf::from("/w")));
        assert_eq!(settings.downloads.complete_dir, Some(PathBuf::from("/c")));
        assert_eq!(settings.servers.len(), 1);
        assert_eq!(settings.servers[0].host, "news.example.com");
        assert_eq!(settings.servers[0].username.as_deref(), Some("u"));
    }

    #[test]
    fn saving_the_same_server_twice_leaves_one_and_another_server_is_added() {
        let once = "[[server]]\nhost = \"news.example.com\"\nport = 563\nconnections = 4\n";
        let settings = applied(once, Some(&server("news.example.com", 563)));
        assert_eq!(settings.servers.len(), 1);
        assert_eq!(
            settings.servers[0].connections, 4,
            "what the file had is kept"
        );
        let settings = applied(once, Some(&server("other.example.com", 563)));
        assert_eq!(settings.servers.len(), 2);
        let settings = applied(once, Some(&server("news.example.com", 119)));
        assert_eq!(settings.servers.len(), 2);
    }

    #[test]
    fn with_no_server_only_the_folders_are_written() {
        let settings = applied("", None);
        assert!(settings.servers.is_empty());
        assert_eq!(settings.work_dir, Some(PathBuf::from("/w")));
    }

    #[test]
    fn a_token_is_32_hex_characters_and_its_hash_ignores_surrounding_space() {
        let token = new_token().unwrap();
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(token, new_token().unwrap());
        assert_eq!(token_hash(&format!(" {token}\n")), token_hash(&token));
        assert_ne!(token_hash(&token), token_hash("other"));
    }
}
