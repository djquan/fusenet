//! The server's own HTML pages, from the templates in `templates/`. askama escapes every value
//! it prints; nothing here marks a string safe.

use std::path::Path;

use askama::Template;

use super::auth::password::MIN_LEN;

fn render(page: &impl Template) -> String {
    page.render().unwrap_or_else(|error| {
        tracing::error!(%error, "a page did not render");
        "fusenet could not render this page".to_owned()
    })
}

#[derive(Template)]
#[template(path = "refused.html")]
struct Refused<'a> {
    host: &'a str,
    config_path: String,
}

/// The page for a `Host` that is not allowed. It names the host and the setting that adds it.
pub fn refused(host: &str, config_path: &Path) -> String {
    render(&Refused {
        host,
        config_path: config_path.display().to_string(),
    })
}

#[derive(Template)]
#[template(path = "login.html")]
struct Login<'a> {
    action: &'a str,
    message: Option<&'a str>,
}

/// The login form, with a reason above it when the last try failed.
pub fn login(action: &str, message: Option<&str>) -> String {
    render(&Login { action, message })
}

#[derive(Template)]
#[template(path = "home.html")]
struct Home<'a> {
    engine_running: bool,
    logout_action: &'a str,
}

/// The page of `/` until the UI milestone. An empty `logout_action` shows no log-out button, for
/// a visitor who got in without a session.
pub fn home(engine_running: bool, logout_action: &str) -> String {
    render(&Home {
        engine_running,
        logout_action,
    })
}

/// What the setup form holds besides the password and the token, which are never sent back.
#[derive(Debug, Clone, Default)]
pub struct SetupForm {
    pub server_host: String,
    pub server_port: String,
    pub server_tls: bool,
    pub server_username: String,
    pub work_dir: String,
    pub complete_dir: String,
}

#[derive(Template)]
#[template(path = "setup.html")]
struct Setup<'a> {
    action: &'a str,
    errors: &'a [String],
    tested: Option<&'a str>,
    form: &'a SetupForm,
    min_password: usize,
}

/// The first-run form, with what is wrong with the last submit and what its test found.
pub fn setup(action: &str, errors: &[String], tested: Option<&str>, form: &SetupForm) -> String {
    render(&Setup {
        action,
        errors,
        tested,
        form,
        min_password: MIN_LEN,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: &str = "<img src=x onerror=alert(1)>\"'&";

    fn assert_escaped(page: &str) {
        assert!(!page.contains("<img"), "{page}");
        assert!(
            page.contains("&#60;img src=x onerror=alert(1)&#62;&#34;&#39;&#38;"),
            "{page}"
        );
    }

    #[test]
    fn a_host_name_is_escaped_where_the_refusal_page_prints_it() {
        assert_escaped(&refused(HOSTILE, Path::new("/c/<b>.toml")));
        assert!(refused("evil.example.com", Path::new("/c/config.toml")).contains("allowed_hosts"));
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
        let page = setup("/setup", &[HOSTILE.to_owned()], Some(HOSTILE), &form);
        assert_escaped(&page);
    }

    #[test]
    fn the_login_page_escapes_its_message_and_posts_to_its_action() {
        let page = login("/fusenet/login", Some(HOSTILE));
        assert_escaped(&page);
        assert!(page.contains(r#"action="/fusenet/login""#));
        assert!(!login("/login", None).contains("role=\"alert\""));
    }

    #[test]
    fn the_setup_form_never_has_a_value_for_a_password_or_the_token() {
        let page = setup("/setup", &[], None, &SetupForm::default());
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
    fn the_home_page_shows_a_log_out_button_only_with_a_session() {
        assert!(home(true, "/logout").contains("action=\"/logout\""));
        assert!(!home(false, "").contains("<form"));
        assert!(home(false, "").contains("No news server"));
    }
}
