//! What an import does, worked out against the config it goes into, before anything is written.
//!
//! Every item the source gave is compared with what the config holds, and ends in one of four
//! ways: added, replaced (only with `--replace`), already there (the config holds what the source
//! says), or left alone (with the reason). The new text of the file is built along the way, and each
//! item is checked by the same `Settings::parse` that reads the file at run time, so what a plan
//! says it adds, the file really accepts.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use fusenet_config::toml_edit::{DocumentMut, Item, Table, Value};
use fusenet_config::{
    AppKind, ConfigFile, HttpUrl, Secret, SecretSource, Settings, WebSecret, parse_rate, parse_size,
};

use crate::edit::{self, Field};
use crate::error::ImportError;
use crate::model::{
    AppIntent, CategoryIntent, Found, Group, IndexerIntent, Intent, Kind, Replace, Said,
    ServerIntent, Setting, What, field_label, listed, setting_label, shown_setting,
};

/// The password rules of the web UI, which this crate does not own.
pub trait Passwords {
    /// Why `plain` cannot be the UI password, if it cannot.
    fn check(&self, plain: &str) -> Result<(), String>;
    /// The hash to store for `plain`. Slow.
    fn hash(&self, plain: &str) -> Result<String, String>;
    /// Whether `stored` is the hash of `plain`. Slow.
    fn matches(&self, plain: &str, stored: &str) -> bool;
}

/// The checks of Settings, Categories and Settings, Downloads, which the server owns.
pub trait WebChecks {
    /// Why a category may not have the folder `dir`, if it may not.
    fn category_folder(&self, dir: &str) -> Result<(), String>;
    /// Why `setting` may not be written now, if it may not.
    fn setting(&self, setting: &Setting) -> Result<(), String>;
}

/// Who imports, which decides what the import may write.
#[derive(Clone, Copy)]
pub enum Origin<'a> {
    /// The operator, with `fusenet import` on their own file: everything the source has.
    Operator,
    /// A session of the web UI. `scripts_dir` and a category's `script` are set only in
    /// `config.toml`, so they are not imported, a category's folder that would be written passes
    /// the checks of Settings, Categories, and a setting that would be written those of Settings,
    /// Downloads.
    Web(&'a dyn WebChecks),
}

/// What the person asked for.
#[derive(Clone, Copy)]
pub struct Options<'a> {
    /// Where the config holds an item with the same name or key, and other values, the groups
    /// that take the source's values.
    pub replace: Replace,
    pub origin: Origin<'a>,
}

/// Why a web session's import leaves a script out.
fn config_only() -> Said {
    Said::new(
        "set only in config.toml, not from the web UI",
        "Set only in config.toml.",
    )
}

/// What a line says when the config holds what the source says.
fn already() -> Said {
    Said::new("the config holds it already", "Already the same.")
}

/// What a line says of a key or the password that an environment variable or a file gives.
fn held_elsewhere(cli: String) -> Said {
    Said::new(
        cli,
        "Yours comes from an environment variable or a file. Change it there.",
    )
}

/// `found` without what `origin` may not write, each such part a line of its own that says why.
fn allowed(found: Vec<Found>, origin: Origin) -> Vec<Found> {
    if matches!(origin, Origin::Operator) {
        return found;
    }
    let mut kept = Vec::with_capacity(found.len());
    for mut item in found {
        match &mut item.what {
            What::Take(Intent::Setting(Setting::ScriptsDir(_))) => {
                item.what = What::Skip(config_only());
                kept.push(item);
            }
            What::Take(Intent::Category(category)) if category.script.is_some() => {
                category.script = None;
                let script = Found::skip(
                    Kind::Setting,
                    format!("script of {}", category.name),
                    config_only(),
                );
                kept.push(item);
                kept.push(script);
            }
            _ => kept.push(item),
        }
    }
    kept
}

/// The config an import goes into, as it is now.
#[derive(Debug, Clone)]
pub struct Target {
    pub(crate) text: String,
    pub(crate) settings: Settings,
    pub(crate) secrets: BTreeMap<WebSecret, Secret>,
    /// The `[web]` secrets whose value comes from an environment variable or a file.
    pub(crate) held_elsewhere: BTreeSet<WebSecret>,
    /// Every indexer id that the data directory has ever held.
    pub(crate) used_ids: BTreeSet<u16>,
}

impl Target {
    /// The config file that is there.
    pub fn existing(file: &ConfigFile) -> Result<Self, ImportError> {
        let mut secrets = BTreeMap::new();
        let mut held_elsewhere = BTreeSet::new();
        for which in WebSecret::ALL {
            if let Some(secret) = file.web_secret(which)? {
                secrets.insert(which, secret);
                if matches!(
                    file.settings().web.secret(which),
                    Some(SecretSource::Env(_) | SecretSource::File(_))
                ) {
                    held_elsewhere.insert(which);
                }
            }
        }
        Ok(Self {
            text: file.text().to_owned(),
            settings: file.settings().clone(),
            secrets,
            held_elsewhere,
            used_ids: crate::ids::used(file.data_dir()),
        })
    }

    /// The value of a `[web]` secret now, from wherever the config gets it.
    pub fn web_secret(&self, which: WebSecret) -> Option<&Secret> {
        self.secrets.get(&which)
    }

    /// A config file that is not there yet, which will start as `base_text`.
    pub fn fresh(base_text: &str) -> Result<Self, ImportError> {
        Ok(Self {
            text: base_text.to_owned(),
            settings: Settings::parse(base_text)?,
            secrets: BTreeMap::new(),
            held_elsewhere: BTreeSet::new(),
            used_ids: BTreeSet::new(),
        })
    }
}

/// How an item ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Added to the config.
    Imported,
    /// Was in the config with other values, and now has the source's.
    Replaced,
    /// The config holds what the source says already.
    AlreadyThere,
    /// Not imported.
    Skipped,
}

impl Verdict {
    /// Whether the item is in the config afterwards as the source has it.
    pub fn is_imported(self) -> bool {
        matches!(self, Self::Imported | Self::Replaced)
    }
}

/// One line of the report.
#[derive(Debug, Clone)]
pub struct Line {
    pub kind: Kind,
    /// The name the source or the config gives it: `work_dir`, `*`, `api_key`.
    pub name: String,
    /// The name the Import page gives it: `Downloads in progress`, `Default`, `API key`.
    pub label: String,
    pub verdict: Verdict,
    /// What was kept of it, or why it was not imported.
    pub detail: Said,
    /// The group whose say-so replaces it, when the config holds it with other values: it was
    /// replaced, or would be with that group's say-so.
    pub group: Option<Group>,
}

/// What the Import page calls the item `name` of the kind `kind`.
fn label(kind: Kind, name: &str) -> String {
    let label = match kind {
        Kind::Setting => setting_label(name),
        Kind::Key => match name {
            "api_key" => Some("API key"),
            "nzb_key" => Some("NZB key"),
            "feed_key" => Some("Feed key"),
            "prowlarr_api_key" => Some("Prowlarr API key"),
            _ => None,
        },
        Kind::Password => Some("Password"),
        Kind::Category if name == "*" => Some("Default"),
        _ => None,
    };
    label.map_or_else(|| name.to_owned(), str::to_owned)
}

/// What an import will do.
#[derive(Debug, Clone)]
pub struct Plan {
    /// One line for each thing in the source, in the order the source has them.
    pub lines: Vec<Line>,
    pub(crate) new_text: String,
    pub(crate) web: Vec<(usize, WebSecret, Secret)>,
    pub(crate) password: Option<(usize, Secret)>,
    /// Whether applying it writes anything.
    pub(crate) changed: bool,
}

impl Plan {
    /// The text the config file will have, with the keys and the password still to be stored.
    pub fn new_text(&self) -> &str {
        &self.new_text
    }

    /// Whether applying the plan writes anything.
    pub fn changes_anything(&self) -> bool {
        self.changed
    }

    /// The lines that are in the config afterwards.
    pub fn imported(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(|line| line.verdict.is_imported())
    }

    /// The lines that are not.
    pub fn skipped(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(|line| !line.verdict.is_imported())
    }
}

/// Compares `found` with `target` and decides what each item becomes.
pub fn plan(
    found: Vec<Found>,
    target: &Target,
    options: &Options,
    passwords: &dyn Passwords,
) -> Plan {
    let found = allowed(found, options.origin);
    let mut state = State::new(target, *options, passwords, &found);
    for item in found {
        let at = state.lines.len();
        let value = match (&item.from, &item.what) {
            (Some(from), What::Take(Intent::Setting(setting))) => Said::new(
                format!("from {from}: {}", setting.text()),
                format!("{}.", setting.shown()),
            ),
            _ => Said::default(),
        };
        let (verdict, mut detail) = match item.what {
            What::Skip(reason) => (Verdict::Skipped, reason),
            What::Take(intent) => state.take(at, intent),
        };
        if verdict.is_imported() {
            let notes = item.notes.into_iter().fold(value, Said::and);
            detail = notes.and(detail);
        }
        let name = state.rename.take().unwrap_or(item.name);
        state.lines.push(Line {
            kind: item.kind,
            label: label(item.kind, &name),
            name,
            verdict,
            detail,
            group: state.differs.take(),
        });
    }
    let new_text = state.doc.to_string();
    Plan {
        changed: new_text != target.text || !state.web.is_empty() || state.password.is_some(),
        lines: state.lines,
        new_text,
        web: state.web,
        password: state.password,
    }
}

struct State<'a> {
    target: &'a Target,
    options: Options<'a>,
    passwords: &'a dyn Passwords,
    doc: DocumentMut,
    settings: Settings,
    lines: Vec<Line>,
    web: Vec<(usize, WebSecret, Secret)>,
    password: Option<(usize, Secret)>,
    /// The ids a source wants for indexers it will add, which no other indexer may take first.
    reserved_ids: BTreeSet<u16>,
    taken_ids: BTreeSet<u16>,
    /// The name an item got when its own was in use.
    rename: Option<String>,
    /// The group of the item being planned, when the config holds it with other values.
    differs: Option<Group>,
    /// For each indexer of the source in turn, the indexer of the config it is.
    indexer_matches: VecDeque<Option<usize>>,
    /// The apps of the config that an app of the source has been matched to.
    claimed_apps: BTreeSet<usize>,
}

/// The longest config file an import makes. The full 999 indexers take a fifth of it. Each item is
/// tried against the whole file, so what an import costs grows with the square of this.
const MAX_CONFIG: usize = 1024 * 1024;

/// The reason an item could not be edited in.
type Refusal = String;
/// What happened to an item, and what to say about it.
type Outcome = (Verdict, Said);

impl<'a> State<'a> {
    fn new(
        target: &'a Target,
        options: Options<'a>,
        passwords: &'a dyn Passwords,
        found: &[Found],
    ) -> Self {
        let doc: DocumentMut = target.text.parse().unwrap_or_default();
        let mut taken_ids = target.used_ids.clone();
        taken_ids.extend(target.settings.indexers.iter().map(|i| i.id.get()));
        let indexer_matches = match_indexers(&target.settings, found);
        let mut reserved_ids = BTreeSet::new();
        let mut matches = indexer_matches.iter();
        for item in found {
            if let What::Take(Intent::Indexer(indexer)) = &item.what {
                let matched = matches.next().copied().flatten();
                if let Some(id) = indexer.wanted_id.filter(in_range)
                    && matched.is_none()
                    && !taken_ids.contains(&id)
                {
                    reserved_ids.insert(id);
                }
            }
        }
        Self {
            target,
            options,
            passwords,
            doc,
            settings: target.settings.clone(),
            lines: Vec::new(),
            web: Vec::new(),
            password: None,
            reserved_ids,
            taken_ids,
            rename: None,
            differs: None,
            indexer_matches,
            claimed_apps: BTreeSet::new(),
        }
    }

    /// Whether the config's own value of an item that differs, in `group`, is replaced. Either
    /// way, the item's line belongs to `group`.
    fn replaces(&mut self, group: Group) -> bool {
        self.differs = Some(group);
        self.options.replace.allows(group)
    }

    fn take(&mut self, at: usize, intent: Intent) -> Outcome {
        match intent {
            Intent::Server(server) => self.server(server),
            Intent::Category(category) => self.category(category),
            Intent::Indexer(indexer) => self.indexer(indexer),
            Intent::App(app) => self.app(app),
            Intent::Key(which, secret) => self.key(at, which, secret),
            Intent::Password(secret) => self.password(at, secret),
            Intent::Setting(setting) => self.setting(setting),
        }
    }

    /// Edits the document, and keeps the edit only if the file still reads. On a refusal the
    /// document and the settings are as they were.
    fn commit(
        &mut self,
        change: impl FnOnce(&mut DocumentMut) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let before = self.doc.clone();
        let result = change(&mut self.doc).and_then(|()| {
            let text = self.doc.to_string();
            if text.len() > MAX_CONFIG {
                return Err("the config file would be larger than 1 MiB with it".to_owned());
            }
            Settings::parse(&text)
                .map(|settings| self.settings = settings)
                .map_err(|error| format!("fusenet would not accept it: {error}"))
        });
        if result.is_err() {
            self.doc = before;
        }
        result
    }

    /// The part of an edit every table kind shares: a new table, or the fields on one that is there.
    fn put(
        &mut self,
        array: &'static str,
        existing: Option<usize>,
        fields: Vec<Field>,
        group: Group,
    ) -> Result<Outcome, Refusal> {
        match existing {
            None => {
                self.commit(|doc| {
                    let mut table = Table::new();
                    edit::write(&mut table, &fields);
                    edit::tables(doc, array)?.push(table);
                    Ok(())
                })?;
                Ok((Verdict::Imported, Said::default()))
            }
            Some(index) => {
                let differing = {
                    let table = self
                        .doc
                        .get(array)
                        .and_then(Item::as_array_of_tables)
                        .and_then(|tables| tables.get(index))
                        .ok_or_else(|| {
                            format!("the config has no [[{array}]] number {}", index + 1)
                        })?;
                    edit::differing(table, &fields)
                };
                if differing.is_empty() {
                    return Ok((Verdict::AlreadyThere, already()));
                }
                let list = differing.join(", ");
                let labels: Vec<&str> = differing.iter().map(|key| field_label(key)).collect();
                let labels = listed(&labels);
                self.differs = Some(group);
                if !self.options.replace.allows(group) {
                    return Ok((
                        Verdict::Skipped,
                        Said::new(
                            format!(
                                "the config has one that differs in {list}; run with --replace to use the imported values"
                            ),
                            format!("Yours differs in {labels}."),
                        ),
                    ));
                }
                self.commit(|doc| {
                    let table = edit::tables(doc, array)?
                        .get_mut(index)
                        .ok_or_else(|| "the config changed under the import".to_owned())?;
                    edit::write(table, &fields);
                    Ok(())
                })?;
                Ok((
                    Verdict::Replaced,
                    Said::new(
                        format!("replaced {list}"),
                        format!("Takes the imported {labels}."),
                    ),
                ))
            }
        }
    }

    fn finish(result: Result<Outcome, Refusal>) -> Outcome {
        result.unwrap_or_else(|reason| (Verdict::Skipped, reason.into()))
    }

    // Servers --------------------------------------------------------------------------------

    fn server(&mut self, server: ServerIntent) -> Outcome {
        let default_port = if server.tls { 563 } else { 119 };
        let port = server.port.unwrap_or(default_port);
        let existing = self.settings.servers.iter().position(|have| {
            have.host.eq_ignore_ascii_case(&server.host)
                && have.port == port
                && have.username == server.username
        });
        let mut fields = vec![
            Field::set("host", server.host.as_str()),
            Field::set("port", i64::from(port)).or_default(i64::from(default_port)),
            Field::set("tls", server.tls).or_default(true),
        ];
        if let Some(user) = &server.username {
            fields.push(Field::set("username", user.as_str()));
        }
        if let Some(password) = &server.password {
            fields.push(Field::secret(
                "password",
                &["password_env", "password_file"],
                password.expose(),
            ));
        }
        fields.push(Field::set("connections", i64::from(server.connections)).or_default(10));
        fields.push(Field::set("priority", i64::from(server.priority)).or_default(0));
        fields.push(Field::set("enabled", server.enabled).or_default(true));
        let mut renamed = Said::default();
        if existing.is_none() {
            let taken = |candidate: &str| {
                self.settings
                    .servers
                    .iter()
                    .any(|have| have.name.eq_ignore_ascii_case(candidate))
            };
            let chosen = free_name(&server.name, taken);
            if chosen != server.name {
                renamed = format!("renamed {chosen}, the name {} is in use", server.name).into();
                self.rename = Some(chosen.clone());
            }
            fields.insert(0, Field::set("name", chosen));
        }
        let mut outcome = Self::finish(self.put("server", existing, fields, Group::Sources));
        if let Some(have) = existing.and_then(|index| self.settings.servers.get(index)) {
            outcome.1 = Said::new(
                format!("{} (the config's server {})", outcome.1, have.name),
                Said::new("", outcome.1.web.clone())
                    .and(Said::new("", format!("It is your server {}.", have.name)))
                    .web,
            );
        } else if outcome.0.is_imported() {
            outcome.1 = renamed;
        }
        outcome
    }

    // Categories -----------------------------------------------------------------------------

    fn category(&mut self, category: CategoryIntent) -> Outcome {
        let existing = self
            .settings
            .categories
            .iter()
            .position(|have| have.name.eq_ignore_ascii_case(&category.name));
        let mut fields = vec![Field::set("name", category.name.as_str())];
        if let Some(dir) = &category.dir {
            if let Origin::Web(checks) = self.options.origin
                && writes_category_dir(
                    &self.settings,
                    &category.name,
                    dir,
                    self.options.replace.allows(Group::Categories),
                )
                && let Err(reason) = checks.category_folder(dir)
            {
                return (Verdict::Skipped, reason.into());
            }
            fields.push(Field::set("dir", dir.as_str()));
        }
        if let Some(pp) = category.pp {
            fields.push(Field::set("pp", i64::from(pp)));
        }
        fields.push(Field::set("priority", category.priority.name()).or_default("default"));
        if let Some(script) = &category.script {
            fields.push(Field::set("script", script.as_str()));
        }
        if !category.newznab.is_empty() {
            fields.push(Field::union("newznab", &category.newznab));
        }
        if existing.is_some() {
            fields.remove(0);
        }
        Self::finish(self.put("category", existing, fields, Group::Categories))
    }

    // Indexers -------------------------------------------------------------------------------

    fn indexer(&mut self, indexer: IndexerIntent) -> Outcome {
        let existing = self.indexer_matches.pop_front().flatten();
        let url: HttpUrl = match indexer.url.parse() {
            Ok(url) => url,
            Err(error) => {
                return (
                    Verdict::Skipped,
                    format!("its address is not usable: {error}").into(),
                );
            }
        };
        let mut fields = Vec::new();
        let mut note = Said::default();
        if existing.is_none() {
            let (id, said) = match self.assign_id(indexer.wanted_id) {
                Ok(found) => found,
                Err(reason) => return (Verdict::Skipped, reason.into()),
            };
            fields.push(Field::set("id", i64::from(id)));
            note = said;
        }
        fields.push(Field::set("name", indexer.name.as_str()));
        fields.push(Field::set("url", url.as_str()));
        fields.push(Field::set("api_path", indexer.api_path.as_str()).or_default("/api"));
        if let Some(key) = &indexer.api_key {
            fields.push(Field::secret(
                "api_key",
                &["api_key_env", "api_key_file"],
                key.expose(),
            ));
        }
        fields.push(Field::set("enabled", indexer.enabled).or_default(true));
        fields.push(Field::set("allow_private", indexer.allow_private).or_default(false));
        fields.push(Field::set("priority", i64::from(indexer.priority)).or_default(25));
        if let Some(limit) = indexer.query_limit {
            fields.push(Field::set("query_limit", i64::from(limit)));
        }
        if let Some(limit) = indexer.grab_limit {
            fields.push(Field::set("grab_limit", i64::from(limit)));
        }
        if indexer.query_limit.is_some() || indexer.grab_limit.is_some() {
            fields.push(Field::set("limits_unit", indexer.limits_unit.name()).or_default("day"));
        }
        if let Some(seconds) = indexer.timeout_secs {
            fields.push(Field::set("timeout", format!("{seconds}s")).or_default("15s"));
        }
        if !indexer.additional_parameters.is_empty() {
            fields.push(Field::set(
                "additional_parameters",
                indexer.additional_parameters.as_str(),
            ));
        }
        if existing.is_some() {
            fields.retain(|field| field.key != "name");
        }
        let mut outcome = Self::finish(self.put("indexer", existing, fields, Group::Sources));
        if let Some(have) = existing.and_then(|index| self.settings.indexers.get(index)) {
            outcome.1 = Said::new(
                format!(
                    "{} (the config's indexer {}, id {})",
                    outcome.1,
                    have.name,
                    have.id.get()
                ),
                Said::new("", outcome.1.web.clone())
                    .and(Said::new("", format!("It is your indexer {}.", have.name)))
                    .web,
            );
        } else if outcome.0.is_imported() {
            outcome.1 = note;
        }
        outcome
    }

    /// The id a new indexer gets: the one the source had if the config can take it, else the
    /// lowest that no indexer has ever had and no other import wants.
    fn assign_id(&mut self, wanted: Option<u16>) -> Result<(u16, Said), Refusal> {
        let reason = match wanted.filter(in_range) {
            Some(id) if !self.taken_ids.contains(&id) => {
                self.taken_ids.insert(id);
                return Ok((id, Said::new(format!("id {id} kept"), "")));
            }
            Some(id)
                if self.target.used_ids.contains(&id)
                    && !self
                        .settings
                        .indexers
                        .iter()
                        .any(|have| have.id.get() == id) =>
            {
                format!("id {id} was once another indexer's, and an id is never given twice")
            }
            Some(id) => format!("id {id} is another indexer's"),
            None => "its id is not one of fusenet's 1 to 999".to_owned(),
        };
        let id = (1..=fusenet_config::IndexerId::MAX)
            .find(|id| !self.taken_ids.contains(id) && !self.reserved_ids.contains(id))
            .ok_or_else(|| "all 999 indexer ids have been used".to_owned())?;
        self.taken_ids.insert(id);
        Ok((
            id,
            Said::new(
                format!(
                    "id {id}, because {reason}; an app that keeps this indexer's old address needs its sync to run"
                ),
                format!(
                    "Number {id}, because {reason}. An app that keeps this indexer's old address needs a sync."
                ),
            ),
        ))
    }

    // Apps -----------------------------------------------------------------------------------

    fn app(&mut self, app: AppIntent) -> Outcome {
        let url: HttpUrl = match app.url.parse() {
            Ok(url) => url,
            Err(error) => {
                return (
                    Verdict::Skipped,
                    format!("its address is not usable: {error}").into(),
                );
            }
        };
        if let Err(error) = app.fusenet_url.parse::<HttpUrl>() {
            return (
                Verdict::Skipped,
                format!("the address the app uses for Prowlarr is not usable: {error}").into(),
            );
        }
        let existing = self
            .settings
            .apps
            .iter()
            .enumerate()
            .filter(|(index, have)| {
                have.kind == app.kind
                    && same_url(&have.url, &url)
                    && !self.claimed_apps.contains(index)
            })
            .min_by_key(|(_, have)| !have.name.eq_ignore_ascii_case(&app.name))
            .map(|(index, _)| index);
        if let Some(index) = existing {
            self.claimed_apps.insert(index);
        }
        let mut fields = vec![
            Field::set("kind", app.kind.name()),
            Field::set("url", url.as_str()),
        ];
        if let Some(key) = &app.api_key {
            fields.push(Field::secret(
                "api_key",
                &["api_key_env", "api_key_file"],
                key.expose(),
            ));
        }
        fields.push(Field::set("fusenet_url", app.fusenet_url.as_str()));
        fields.push(Field::set("category", app.category.as_str()));
        fields.push(
            Field::set("sync", if app.sync_full { "full" } else { "off" }).or_default("full"),
        );
        if existing.is_none() {
            let taken = |candidate: &str| {
                self.settings
                    .apps
                    .iter()
                    .any(|have| have.name.eq_ignore_ascii_case(candidate))
            };
            let name = free_name(&app.name, taken);
            if name != app.name {
                self.rename = Some(name.clone());
            }
            fields.insert(0, Field::set("name", name));
        }
        let mut outcome = Self::finish(self.put("app", existing, fields, Group::Sources));
        if outcome.0.is_imported()
            && existing.is_none()
            && let Some(made) = self.ensure_category(app.kind, &app.category)
        {
            outcome.1 = outcome.1.and(made);
        }
        outcome
    }

    /// Makes the category an app's downloads go in, if the config has none of that name.
    fn ensure_category(&mut self, kind: AppKind, name: &str) -> Option<Said> {
        if self
            .settings
            .categories
            .iter()
            .any(|have| have.name.eq_ignore_ascii_case(name))
        {
            return None;
        }
        let newznab = match kind {
            AppKind::Sonarr => 5000,
            AppKind::Radarr => 2000,
            AppKind::Lidarr => 3000,
        };
        let fields = vec![
            Field::set("name", name),
            Field::set("dir", name),
            Field::union("newznab", &[newznab]),
        ];
        self.commit(|doc| {
            let mut table = Table::new();
            edit::write(&mut table, &fields);
            edit::tables(doc, "category")?.push(table);
            Ok(())
        })
        .ok()
        .map(|()| {
            Said::new(
                format!("made the category {name}, which the app's downloads go in"),
                format!("Adds the category {name} for its downloads."),
            )
        })
    }

    // Keys and the password ------------------------------------------------------------------

    fn key(&mut self, at: usize, which: WebSecret, secret: Secret) -> Outcome {
        let key = which.key();
        match self.target.secrets.get(&which) {
            None => {
                self.web.push((at, which, secret));
                (Verdict::Imported, Said::default())
            }
            Some(have) if have.expose() == secret.expose() => (
                Verdict::AlreadyThere,
                Said::new("the config holds the same value", "Already the same."),
            ),
            Some(_) if self.target.held_elsewhere.contains(&which) => (
                Verdict::Skipped,
                held_elsewhere(format!(
                    "the config takes {key} from an environment variable or a file; change it there"
                )),
            ),
            Some(_) if self.replaces(Group::Secrets) => {
                self.web.push((at, which, secret));
                (
                    Verdict::Replaced,
                    Said::new(
                        "replaced the config's key",
                        "Replaces the key you have, which apps may use.",
                    ),
                )
            }
            Some(_) => (
                Verdict::Skipped,
                Said::new(
                    format!(
                        "the config has another {key}, which apps may use; run with --replace to use the imported one"
                    ),
                    "You have another key, which apps may use.",
                ),
            ),
        }
    }

    fn password(&mut self, at: usize, secret: Secret) -> Outcome {
        if let Err(reason) = self.passwords.check(secret.expose()) {
            let web = Said::from(reason.as_str()).web;
            return (
                Verdict::Skipped,
                Said::new(
                    format!("{reason}; set one with `fusenet auth set-password`"),
                    web,
                ),
            );
        }
        match self.target.secrets.get(&WebSecret::PasswordHash) {
            None => {
                self.password = Some((at, secret));
                (
                    Verdict::Imported,
                    Said::new(
                        "hashed with the web UI's own scheme",
                        "Becomes your fusenet password.",
                    ),
                )
            }
            Some(stored) if self.passwords.matches(secret.expose(), stored.expose()) => (
                Verdict::AlreadyThere,
                Said::new("the config's password is the same", "Already the same."),
            ),
            Some(_) if self.target.held_elsewhere.contains(&WebSecret::PasswordHash) => (
                Verdict::Skipped,
                held_elsewhere(
                    "the config takes password_hash from an environment variable or a file; change it there"
                        .to_owned(),
                ),
            ),
            Some(_) if self.replaces(Group::Secrets) => {
                self.password = Some((at, secret));
                (
                    Verdict::Replaced,
                    Said::new(
                        "replaced the config's password",
                        "Replaces your fusenet password.",
                    ),
                )
            }
            Some(_) => (
                Verdict::Skipped,
                Said::new(
                    "the config has another password; run with --replace to use the imported one",
                    "You have another password.",
                ),
            ),
        }
    }

    // Single settings ------------------------------------------------------------------------

    fn setting(&mut self, setting: Setting) -> Outcome {
        let (table, key) = slot(&setting);
        let wanted = setting.text();
        let existing = existing_text(&self.doc, table, key);
        match existing {
            Some(have) if same_setting(&setting, &have) => (Verdict::AlreadyThere, already()),
            Some(have) if !self.replaces(setting.group()) => (
                Verdict::Skipped,
                Said::new(
                    format!("the config has {key} = {have}; run with --replace to use {wanted}"),
                    format!(
                        "You have {}; the file has {}.",
                        shown_setting(key, &have),
                        setting.shown()
                    ),
                ),
            ),
            have => {
                if let Origin::Web(checks) = self.options.origin
                    && let Err(reason) = checks.setting(&setting)
                {
                    return (Verdict::Skipped, reason.into());
                }
                let result = self.commit(|doc| {
                    let table = match table {
                        Some(name) => edit::table(doc, name)?,
                        None => doc.as_table_mut(),
                    };
                    edit::set(table, key, Value::from(wanted.as_str()));
                    Ok(())
                });
                match (result, have) {
                    (Ok(()), Some(have)) => (
                        Verdict::Replaced,
                        Said::new(
                            format!("replaced {key}"),
                            format!("Instead of {}.", shown_setting(key, &have)),
                        ),
                    ),
                    (Ok(()), None) => (Verdict::Imported, Said::default()),
                    (Err(reason), _) => (Verdict::Skipped, reason.into()),
                }
            }
        }
    }
}

/// Whether a plan against `settings` writes `dir` as the folder of the category `name`: when the
/// settings have no such category, or have it with another folder and `replace` is set. A web
/// session's import checks a category folder on the disk only then.
pub fn writes_category_dir(settings: &Settings, name: &str, dir: &str, replace: bool) -> bool {
    match settings
        .categories
        .iter()
        .find(|have| have.name.eq_ignore_ascii_case(name))
    {
        None => true,
        Some(have) => replace && have.dir != Path::new(dir),
    }
}

/// For each indexer of `found`, in order, the indexer of the settings that is it: the same
/// address and API path, and the same key or the same number. One indexer of the settings is
/// matched once, so two indexers of the source that look alike stay two. One with the source's
/// number is preferred.
fn match_indexers(settings: &Settings, found: &[Found]) -> VecDeque<Option<usize>> {
    let mut claimed = BTreeSet::new();
    let mut matches = VecDeque::new();
    for item in found {
        let What::Take(Intent::Indexer(indexer)) = &item.what else {
            continue;
        };
        let Ok(url) = indexer.url.parse::<HttpUrl>() else {
            matches.push_back(None);
            continue;
        };
        let key = indexer.api_key.as_ref().map(Secret::expose);
        let found = settings
            .indexers
            .iter()
            .enumerate()
            .filter(|(index, have)| {
                let same_key = matches!(
                    (&have.api_key, key),
                    (Some(SecretSource::Inline(have)), Some(key)) if have.expose() == key
                ) || (have.api_key.is_none() && key.is_none());
                !claimed.contains(index)
                    && same_url(&have.url, &url)
                    && have.api_path.trim_end_matches('/') == indexer.api_path.trim_end_matches('/')
                    && (same_key || Some(have.id.get()) == indexer.wanted_id)
            })
            .min_by_key(|(_, have)| Some(have.id.get()) != indexer.wanted_id)
            .map(|(index, _)| index);
        if let Some(index) = found {
            claimed.insert(index);
        }
        matches.push_back(found);
    }
    matches
}

fn in_range(id: &u16) -> bool {
    (1..=fusenet_config::IndexerId::MAX).contains(id)
}

fn same_url(a: &HttpUrl, b: &HttpUrl) -> bool {
    a.as_str().eq_ignore_ascii_case(b.as_str())
}

/// `name`, or `name (imported)`, `name (imported 2)` and so on until `taken` says no.
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let first = format!("{name} (imported)");
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|n| format!("{name} (imported {n})"))
        .find(|candidate| !taken(candidate))
        .unwrap_or(first)
}

fn slot(setting: &Setting) -> (Option<&'static str>, &'static str) {
    match setting {
        Setting::WorkDir(_) => (None, "work_dir"),
        Setting::RateLimit(_) => (None, "rate_limit"),
        other => (Some("downloads"), other.key()),
    }
}

fn existing_text(doc: &DocumentMut, table: Option<&str>, key: &str) -> Option<String> {
    let item = match table {
        Some(name) => doc.get(name)?.get(key)?,
        None => doc.get(key)?,
    };
    let text = match item.as_value()? {
        Value::String(text) => text.value().clone(),
        Value::Integer(number) => number.value().to_string(),
        _ => return Some(String::new()),
    };
    (!text.is_empty()).then_some(text)
}

fn same_setting(setting: &Setting, have: &str) -> bool {
    match setting {
        Setting::RateLimit(bytes) | Setting::BandwidthMax(bytes) => {
            parse_rate(have).is_ok_and(|rate| rate.bytes_per_second() == *bytes)
        }
        Setting::DownloadFree(bytes) => parse_size(have).is_ok_and(|size| size.bytes() == *bytes),
        Setting::Permissions(mode) => have.trim_start_matches('0') == mode.trim_start_matches('0'),
        Setting::WorkDir(path)
        | Setting::CompleteDir(path)
        | Setting::WatchDir(path)
        | Setting::ScriptsDir(path) => {
            Path::new(have.trim_end_matches('/')) == Path::new(path.trim_end_matches('/'))
        }
        other => other.text() == have,
    }
}
