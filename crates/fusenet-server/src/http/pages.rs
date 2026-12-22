//! The pages with no visitor: the refusal of a `Host`, the login and the first run. They extend
//! the same layout as the pages of the signed-in site (`ui/`), and askama escapes every value
//! they print; nothing here marks a string safe.

use askama::Template;

use super::auth::password::MIN_LEN;
use super::ui::Chrome;
use crate::server_status::Probe;

/// A page as text. A template that fails to render answers with a sentence, never a panic.
pub(super) fn render(page: &impl Template) -> String {
    page.render().unwrap_or_else(|error| {
        tracing::error!(%error, "a page did not render");
        "fusenet could not render this page".to_owned()
    })
}

#[derive(Template)]
#[template(path = "refused.html")]
struct Refused<'a> {
    chrome: &'a Chrome,
    host: &'a str,
}

/// The page for a `Host` that is not allowed. It names the host and the setting that adds it.
pub fn refused(chrome: &Chrome, host: &str) -> String {
    render(&Refused { chrome, host })
}

#[derive(Template)]
#[template(path = "login.html")]
struct Login<'a> {
    chrome: &'a Chrome,
    action: &'a str,
    message: Option<&'a str>,
    notice: Option<&'a str>,
    next: Option<&'a str>,
}

/// What the login page says besides its form.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoginNote<'a> {
    /// Why the last try failed, as an alert.
    pub message: Option<&'a str>,
    /// Why the visitor is here, as a note ("You are logged out.").
    pub notice: Option<&'a str>,
    /// The page to go to after the login: an address of this site that `ui::landing` has passed.
    pub next: Option<&'a str>,
}

/// The login form, with what the page has to say above it.
pub fn login(chrome: &Chrome, action: &str, note: LoginNote<'_>) -> String {
    render(&Login {
        chrome,
        action,
        message: note.message,
        notice: note.notice,
        next: note.next,
    })
}

/// What the setup form holds. The answer that refuses it has every value the request sent, so that
/// a typo in one field does not cost the others. A test of the news server refuses nothing: its
/// page has no fusenet password, and the news server's as the mask, which the server keeps.
#[derive(Clone, Default)]
pub struct SetupForm {
    pub setup_token: String,
    pub password: String,
    pub confirm: String,
    pub server_host: String,
    pub server_port: String,
    pub server_tls: bool,
    pub server_username: String,
    pub server_password: String,
    pub server_connections: String,
    pub work_dir: String,
    pub complete_dir: String,
}

/// One thing wrong with a submit, and the field it is about. A message with no field is the
/// page's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupError {
    pub field: &'static str,
    pub message: String,
}

impl SetupError {
    pub fn on(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }

    pub fn page(message: impl Into<String>) -> Self {
        Self::on("", message)
    }
}

/// The errors of a submit, as the template asks for them by field.
pub struct SetupErrors<'a>(&'a [SetupError]);

impl SetupErrors<'_> {
    /// The message on `field`, or nothing.
    pub fn of(&self, field: &str) -> &str {
        self.0
            .iter()
            .find(|error| error.field == field)
            .map_or("", |error| error.message.as_str())
    }

    /// The first field with a message, which gets the cursor.
    pub fn first(&self) -> &str {
        self.0
            .iter()
            .find(|error| !error.field.is_empty())
            .map_or("", |error| error.field)
    }

    /// What is wrong with the page as a whole.
    pub fn page(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(|error| error.field.is_empty())
            .map(|error| error.message.as_str())
    }
}

#[derive(Template)]
#[template(path = "setup.html")]
struct Setup<'a> {
    chrome: &'a Chrome,
    action: &'a str,
    errors: SetupErrors<'a>,
    tested: Option<&'a Probe>,
    form: &'a SetupForm,
    min_password: usize,
    password_hint: String,
}

#[derive(Template)]
#[template(path = "setup_result.html")]
struct SetupResult<'a> {
    errors: &'a [SetupError],
    tested: Option<&'a Probe>,
}

/// What the first-run form's last submit found, as the piece htmx puts in the page: what is wrong
/// with the form, or what the test of the news server said. What is wrong with a field is that
/// field's note, which the page's script puts under it.
pub fn setup_result(errors: &[SetupError], tested: Option<&Probe>) -> String {
    render(&SetupResult { errors, tested })
}

/// The first-run form, with what is wrong with the last submit on its fields and what its test
/// found.
pub fn setup(
    chrome: &Chrome,
    action: &str,
    errors: &[SetupError],
    tested: Option<&Probe>,
    form: &SetupForm,
) -> String {
    render(&Setup {
        chrome,
        action,
        errors: SetupErrors(errors),
        tested,
        form,
        min_password: MIN_LEN,
        password_hint: format!("At least {MIN_LEN} characters."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_status::Problem;

    const HOSTILE: &str = "<img src=x onerror=alert(1)>\"'&";

    fn chrome() -> Chrome {
        Chrome {
            base: String::new(),
            css: "/static/app.0123456789abcdef.css".into(),
            icon: "/static/icon.0123456789abcdef.svg".into(),
            htmx: String::new(),
            htmx_sse: String::new(),
            script: String::new(),
            csrf: String::new(),
            session: false,
            nav: Vec::new(),
        }
    }

    fn assert_escaped(page: &str) {
        assert!(!page.contains("<img"), "{page}");
        assert!(
            page.contains("&#60;img src=x onerror=alert(1)&#62;&#34;&#39;&#38;"),
            "{page}"
        );
    }

    #[test]
    fn a_host_name_is_escaped_where_the_refusal_page_prints_it() {
        assert_escaped(&refused(&chrome(), HOSTILE));
        let page = refused(&chrome(), "evil.example.com");
        assert!(page.contains("Names fusenet answers to"), "{page}");
        assert!(!page.contains("allowed_hosts"), "{page}");
    }

    #[test]
    fn a_message_and_the_form_values_are_escaped_where_the_setup_page_prints_them() {
        let form = SetupForm {
            server_host: HOSTILE.into(),
            server_username: HOSTILE.into(),
            work_dir: HOSTILE.into(),
            complete_dir: HOSTILE.into(),
            ..SetupForm::default()
        };
        let page = setup(
            &chrome(),
            "/setup",
            &[SetupError::page(HOSTILE)],
            Some(&Probe::Failed(Problem {
                text: HOSTILE.to_owned(),
                next: HOSTILE.to_owned(),
                detail: HOSTILE.to_owned(),
                login: false,
                lockout: false,
            })),
            &form,
        );
        assert_escaped(&page);
    }

    #[test]
    fn the_login_page_escapes_its_message_and_posts_to_its_action() {
        let page = login(
            &chrome(),
            "/fusenet/login",
            LoginNote {
                message: Some(HOSTILE),
                ..LoginNote::default()
            },
        );
        assert_escaped(&page);
        assert!(page.contains(r#"action="/fusenet/login""#));
        assert!(!login(&chrome(), "/login", LoginNote::default()).contains("role=\"alert\""));
    }

    #[test]
    fn a_setup_form_nobody_has_sent_has_no_value_for_a_password_or_the_token() {
        let page = setup(&chrome(), "/setup", &[], None, &SetupForm::default());
        for name in ["setup_token", "password", "confirm", "server_password"] {
            let field = page
                .split(&format!("name=\"{name}\""))
                .nth(1)
                .and_then(|rest| rest.split('>').next())
                .unwrap();
            assert!(field.contains("value=\"\""), "{name}: {field}");
        }
    }

    #[test]
    fn a_page_with_no_visitor_has_no_navigation_and_no_log_out_and_only_the_first_run_has_a_script()
    {
        let mut first_run = chrome();
        first_run.htmx = "/static/htmx.0123456789abcdef.js".into();
        first_run.script = "/static/app.0123456789abcdef.js".into();
        for (page, scripts) in [
            (login(&chrome(), "/login", LoginNote::default()), 0),
            (
                setup(&first_run, "/setup", &[], None, &SetupForm::default()),
                2,
            ),
            (refused(&chrome(), "x.example"), 0),
        ] {
            assert!(!page.contains("<nav"), "{page}");
            assert_eq!(page.matches("<script").count(), scripts, "{page}");
            assert!(!page.contains("Log out"), "{page}");
            assert!(page.contains("/static/app.0123456789abcdef.css"), "{page}");
        }
    }

    #[test]
    fn the_first_run_page_loads_htmx_and_tests_in_place_into_a_result_that_a_page_also_holds() {
        let mut first_run = chrome();
        first_run.htmx = "/static/htmx.0123456789abcdef.js".into();
        let page = setup(
            &first_run,
            "/fusenet/setup",
            &[],
            None,
            &SetupForm::default(),
        );
        assert!(page.contains(r#"<script src="/static/htmx.0123456789abcdef.js"></script>"#));
        assert!(page.contains(r##"hx-post="/fusenet/setup" hx-target="#setup-result""##));
        assert!(page.contains(
            r#"<div id="setup-result" class="test-result" role="status" aria-live="polite"></div>"#
        ));
        assert!(
            page.find("class=\"actions\"") < page.find("id=\"setup-result\""),
            "the result is under the buttons"
        );
        let found = Probe::Ok {
            ms: 12,
            logged_in: true,
        };
        let after = setup(
            &first_run,
            "/setup",
            &[],
            Some(&found),
            &SetupForm::default(),
        );
        let piece = setup_result(&[], Some(&found));
        assert!(after.contains(&piece), "{after}");
        assert_eq!(setup_result(&[], None), "");
    }
}
