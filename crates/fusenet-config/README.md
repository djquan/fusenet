# fusenet-config

The one settings file of fusenet, read by `fusenet download` and `fusenet serve` alike. It parses and checks the TOML into a typed `Settings`, resolves the secrets the file names (inline, from an environment variable, from a file, or from `secrets.toml`), builds the engine's `Config` from it, and changes the file safely: comments and order survive, and a change that someone else's edit would lose is refused. It owns no download logic and no HTTP.

## Entry points

| Item | Role |
| --- | --- |
| `Settings::parse(&str) -> Result<Settings, ConfigError>` | Parses and checks text. Reads no file and no environment. An unknown key is an error |
| `Settings` | `work_dir`, `rate_limit`, `servers`, `web`, `downloads`, `series`, `categories`, `indexers`, `apps`. Every table but `[[server]]` is optional |
| `Env` | Where the file is and what `~` means: `Env::from_process()`, or `Env::fixed(..)` for a test. `Env::config_path(flag)` is the path rule: `--config`, then `FUSENET_CONFIG`, then `$XDG_CONFIG_HOME/fusenet/config.toml`, then `~/.config/fusenet/config.toml` |
| `ConfigFile::open(path, env)` | Reads the file and `<data_dir>/secrets.toml`, checks them, and remembers what it read |
| `ConfigFile::text()` | The text of the file as last read or written, which the importer plans its edits on |
| `ConfigFile::engine_config()` | The engine's `Config` from the enabled servers, with passwords read and CA files loaded, and which `[[server]]` each engine server is |
| `ConfigFile::work_dir()` | Where jobs in progress live, as the engine would use it: `work_dir` with `~` expanded, else the default under the state directory. Works before any server exists |
| `ConfigFile::web_secret(WebSecret)` | A `[web]` key: `config.toml` first, then its `_env` or `_file` source, then `secrets.toml` |
| `ConfigFile::secret(at, key, source)` | A server, indexer or app secret. A source that gives nothing is an error here |
| `ConfigFile::edit(\|doc\| ..)` | Changes the file through a `toml_edit` document. The result goes through `Settings::parse` before anything is written |
| `ConfigFile::store_secrets(..)`, `ensure_keys()` | Puts `[web]` secrets where their sources let them go, and makes the keys fusenet generates |
| `ConfigFile::create(path, env, text)` | Makes a missing file for a first run, with mode 0600 in a 0700 directory |
| `ConfigFile::check_unchanged()` | Whether the file is still what was read: `WriteError::Changed` if someone changed it since, the refusal every edit would give, and nothing written |
| `ConfigFile::reload()` | Reads both files again. Until then a file that changed on disk refuses every write. A file in which a secret's variable is not set, or its file is missing or empty, and nothing else holds it, is refused (`WriteError::NotReloaded`), and the old state stays. A source that already gave nothing in the running settings, or one of a turned-off server or indexer, does not stop a reload |
| `generate_key()` | 32 hexadecimal characters from the system's random source |
| `parse_rate`, `parse_size`, `parse_duration` | `50MB/s`, `10GB`, `15s` |
| `Secret`, `MASK` | A secret whose `Debug` prints `**********` |

## The file

Every key is optional unless it says required. `x`, `x_env` and `x_file` are one secret key written three ways: at most one may be set. A `_file` holds only the value, and a trailing newline is dropped. An empty string leaves an optional key unset. A relative path is relative to the config file, except `work_dir`, which is relative to the working directory as it always was. `~` means the home directory in every path.

| Key | Default | Meaning and checks |
| --- | --- | --- |
| `work_dir` | `$XDG_STATE_HOME/fusenet/work`, else `~/.local/state/fusenet/work` | Where jobs in progress live |
| `rate_limit` | none | Speed cap, like `50MB/s`. A lowercase `b` means bits and is refused with the rate in bytes |
| `[[server]]` | none | One table per news server, at most 16 enabled |
| `name` | `host` | A label. Two explicit names may not match, ignoring case |
| `enabled` | `true` | A disabled server stays in the file and is never used |
| `host` | required | Not empty |
| `port` | 563 with TLS, 119 without | |
| `tls` | `true` | Implicit TLS |
| `username` | none | Needs one of `password`, `password_env`, `password_file`, and the other way round |
| `password`, `password_env`, `password_file` | none | The login's password. Not a control character |
| `connections` | 10 | At least 1 |
| `priority` | 0 | |
| `pipeline_depth` | 1 | 1 to 64 |
| `ca_file` | the platform's roots | Needs `tls = true` |
| `[web]` | | |
| `listen` | the server's choice | `host:port` as an address, not a name, with a port other than 0 |
| `url_base` | root | `/fusenet`: no `/` at the end, and its first segment is not one `RESERVED_URL_BASES` lists, nor a number |
| `public_url` | none | `http` or `https`, no user name, query or fragment |
| `data_dir` | the config file's directory | The database, stored NZBs and `secrets.toml` |
| `tls_cert_file`, `tls_key_file` | none: plain HTTP | Built-in HTTPS. Both or neither. A PEM certificate chain with the server's own certificate first, and its private key (PKCS#8, SEC1 or PKCS#1). A relative path is relative to the config file |
| `api_key`, `nzb_key`, `feed_key`, `calendar_key`, `prowlarr_api_key`, `password_hash` (each with `_env` and `_file`) | generated for the first four | `password_hash` must look like `pbkdf2-sha256$600000$<salt>$<hash>` |
| `auth` | `required` | `required`, `local_bypass` or `external`. `external` needs `auth_header` and `trusted_proxies` |
| `local_networks`, `trusted_proxies` | empty | Addresses or ranges like `192.168.1.0/24`, parsed over `std::net` |
| `auth_header` | none | A header name like `Remote-User` |
| `allowed_hosts` | empty | Names, or `*.suffix`. Never "no check" |
| `[downloads]` | | |
| `complete_dir`, `watch_dir`, `scripts_dir` | none | |
| `download_free` | none | A size like `10GB` |
| `bandwidth_max` | none | A rate |
| `default_pp` | 3 | 0 to 3 |
| `permissions` | none | Octal like `0775`, with read, write and execute for the owner |
| `no_dupes` | `off` | `off`, `discard`, `pause`, `fail`, `tag` |
| `episode_format` | none | Custom episode file stem in the season folder, for example `"{episode} - {title} [{quality}]"` |
| `movie_format` | none | Custom movie file stem in its library folder, for example `"{title} - {year} [tmdb-{tmdb}]"` |
| `sort_format` | none | Sort unpacked downloads inside the job folder, for example `"{category}/{extension}/{index} - {stem}"`. The original extension is added automatically. [Sorting rules](#sorting-downloads) |
| `unpack_archives` | `false` | [Unpack ZIP, 7z, encrypted single-volume RAR 4 and nested archives](../fusenet-cli/README.md#extended-unpacking) with the system 7-Zip decoder |
| `cleanup_list` | `[]` | Omit files with these extensions from unpacked jobs, for example `["nfo", "sfv"]`. If every file matches, the job fails and keeps its work directory |
| `unwanted_extensions` | `[]` | Refuse the whole unpacked job before publication if a file has one of these extensions, for example `["exe", "scr"]`. This takes precedence over cleanup. Both lists ignore case and accept one leading dot |
| `ignore_samples` | `false` | Omit sample videos from unpacked jobs. A separate word in the file name matches, as in `film.sample.mkv` or `Sample-1.mp4`. `resampled.mkv` stays |
| `history_retention` | `all` | `all`, `days:N` or `number:N` |
| `script_timeout` | `1h` | A duration from `1s` to `24h`: how long a job's script may run before it is killed |
| `local_roots` | empty | Absolute paths |
| `addurl_allowed_hosts` | empty | Names, as `allowed_hosts` |
| `[series]` | | |
| `category` | `series` | The category of a watched show's downloads, whose folder is the library its episodes are filed in. The rule of a category's `name`: 1 to 64 characters, no `/`, `\`, control character or space at either end |
| `rss_every` | `15m` | A duration from `5m` to `24h`: how often the indexers' feeds are read for new episodes |
| `metadata_url` | `https://api.tvmaze.com` | `http` or `https` with no query. A trailing `/` is dropped. Tests point it at the fake TVmaze |
| `[movies]` | | |
| `category` | `films` | As `[series] category`, for watched movies. Not `movies`, which a connected Radarr imports from |
| `rss_every` | `15m` | As `[series] rss_every` |
| `api_key` (and `_env`, `_file`) | none | The operator's own key of TMDB's API, version 3 |
| `region` | `US` | Two letters: the country whose release dates count |
| `metadata_url` | `https://api.themoviedb.org` | As `[series] metadata_url`, for the fake TMDB |
| `[[notify]]` | none | |
| `name` | required | Unique, ignoring case |
| `kind` | required | `pushover`, `webhook`, `discord`, `telegram` or `plex` |
| `enabled` | `true` | |
| `events` | `["episode", "movie", "failed", "stopped"]` | Of `episode`, `movie`, `failed`, `stopped`, `attention` and `finished`. An empty list wants nothing |
| `unresolved_only` | `false` | Wait five extra minutes for failures and recheck them on each attempt |
| `quiet_start`, `quiet_end` | none | Two different `"HH:MM"` times in the [schedule time zone](../../docs/library-and-automation.md#schedule-downloads-and-backups), initially UTC. Automatic delivery waits from the first up to the second, across midnight if needed |
| `digest_at` | none | Daily delivery time as `"HH:MM"` in the schedule time zone. [Delivery times](../../docs/library-and-automation.md#delivery-times) describes which updates are included |
| `snooze_until` | none | Unix time in seconds through year 9999. Resume automatic delivery at or after this time, subject to quiet hours and the digest schedule |
| `endpoint` (or `_env`, `_file`) | required for webhook and Discord | The full URL including its credentials |
| `allow_private` | false | Permit private addresses for webhook and Discord |
| `bot_token`, `chat_id` (or `_env`, `_file`) | required for Telegram | Bot credentials and one chat ID or channel name |
| `api_url` | `https://api.telegram.org` | Only the file can point Telegram to a private Bot API server |
| `server_url`, `section`, `plex_token` | required for Plex | The media server URL, positive numeric library ID and token. The token supports `_env` and `_file`. Only `episode` and `movie` apply, both by default |
| `user_key`, `app_token` (and `_env`, `_file`) | required for Pushover | The key of a Pushover user or group, and the token of the application the operator registered |
| `device` | none | Names of up to 25 letters, digits, `-` and `_`, with a comma between them. Every device when there is none |
| `sound` | none | The name of a sound |
| `[pushover]` | | |
| `url` | `https://api.pushover.net` | As `[series] metadata_url`, for the fake Pushover. One for every destination |
| `[[category]]` | none | |
| `name` | required | 1 to 64 characters, no `/`, `\`, control character or space at either end. Unique, ignoring case. `*` is the default category |
| `dir` | the name, or empty for `*` | Relative folder names with no `.` or `..`, or an absolute path |
| `pp`, `priority`, `script`, `newznab` | inherit, `default`, inherit, empty | `pp` 0 to 3. `script` is a file name in `scripts_dir`, `None` for no script, or `Default` (or no key) for `*`'s. `newznab` numbers are 1000 to 999999 |
| `[[indexer]]` | none | |
| `id` | required | 1 to 999, unique |
| `name`, `url` | required | `url` is `http` or `https` with no query |
| `api_path` | `/api` | |
| `api_key` (and `_env`, `_file`) | none | |
| `enabled`, `allow_private` | `true`, `false` | |
| `priority` | 25 | 1 to 50 |
| `query_limit`, `grab_limit` | none (unlimited) | At least 1, per `limits_unit` (`day` or `hour`) |
| `timeout` | `15s` | At most `10m` |
| `additional_parameters` | empty | No spaces |
| `download` | `proxy` | `proxy` or `redirect` |
| `[[app]]` | none | |
| `name`, `kind`, `url`, `fusenet_url`, `category` | required | `kind` is `sonarr`, `radarr` or `lidarr`. `name` is unique, ignoring case |
| `api_key` (and `_env`, `_file`), `sync` | none, `full` | `sync` is `full` or `off` |

## Example

```rust
use fusenet_config::{AuthMode, Settings};

fn main() -> Result<(), fusenet_config::ConfigError> {
    let settings = Settings::parse(
        r#"
[[server]]
host = "news.example.com"
username = "me"
password_env = "NEWS_PASSWORD"

[web]
listen = "0.0.0.0:7272"
auth = "local_bypass"
local_networks = ["192.168.1.0/24"]
"#,
    )?;
    assert_eq!(settings.servers[0].port, 563);
    assert_eq!(settings.web.auth, AuthMode::LocalBypass);
    let lan = "192.168.1.40".parse().unwrap();
    assert!(settings.web.local_networks[0].contains(lan));

    let error = Settings::parse("[web]\nlisten = \"everywhere\"\n").unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid config: in [web], listen: `everywhere` is not an address with a port like 0.0.0.0:7272"
    );
    Ok(())
}
```

A file edit keeps the comments and refuses what would make the file invalid:

```rust
use fusenet_config::{ConfigFile, Env, WebSecret, toml_edit};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("fusenet-config-readme-{}", std::process::id()));
    let path = dir.join("config.toml");
    let env = Env::fixed(Some(dir.clone()), None, None);
    let mut file = ConfigFile::create(&path, env, "# mine\n[web]\nlisten = \"0.0.0.0:7272\"\n")?;

    assert_eq!(file.ensure_keys()?.len(), 4);
    assert_eq!(file.web_secret(WebSecret::ApiKey)?.unwrap().expose().len(), 32);

    file.edit(|document| {
        document["web"]["auth"] = toml_edit::value("local_bypass");
    })?;
    assert!(std::fs::read_to_string(&path)?.starts_with("# mine\n[web]\n"));

    let refused = file.edit(|document| {
        document["web"]["listen"] = toml_edit::value("everywhere");
    });
    assert!(refused.is_err());

    std::fs::remove_dir_all(dir)?;
    Ok(())
}
```

Both examples run as doctests (`cargo test -p fusenet-config --doc`).

## The writer

`ConfigFile` is one writer's view of the file, and the server gives it to one task. Each change:

1. Builds the new text with `toml_edit` from the text last read, and parses it with `Settings::parse`. Text that does not parse is refused and nothing is touched.
2. Follows symlinks to the real file and writes a temp file beside it, created with `create_new` (which refuses to follow a planted symlink) and a random name, with mode 0600 or the old mode masked with 0600, and the old owner (`fchown`).
3. Writes, fsyncs, and checks the real file is still what was read: `(inode, size, mtime_ns, SHA-256)`. A file that changed is refused until `reload`.
4. Renames over the file and fsyncs the directory.

A directory this process cannot write in, or a file that is a mount point (a single-file bind mount answers `EBUSY` to a rename), is refused with a message. There is no in-place fallback. A generated key or a password hash for such a file goes to `<data_dir>/secrets.toml` instead, written by the same steps, unless `config.toml` itself holds the value: a value kept anywhere else would be hidden by it, so that change is refused. A `[web]` key whose `_env` variable or `_file` holds a value is refused too ("change it there"). One whose source gives nothing, a variable that is not set or is empty or a file that is missing or empty, goes to `secrets.toml`, whether that file holds a key already or not.

## Tests

- `tests/settings.rs` parses the plan's example from `docs/web-server/plan.md` itself, the files `fusenet download` read before `[web]` existed, and every refusal with the message it must give.
- `tests/file.rs` covers the path rule, the order secrets are read in, the engine's config and its errors.
- `tests/writer.rs` has one test for each row of the writer's rules (HP22 of `docs/web-server/plan.md`), on real files in real directories: symlinks, modes, the owner (as root only), concurrent edits, read-only directories, first-run creation, and the keys.
- The tests that need a directory to refuse a write do nothing when run as root, who is not refused.

## Safety

- A secret's `Debug` prints `**********`, and so does everything that holds one: `Settings`, `ConfigFile`, `SecretSource`. An error that quotes a value never quotes a secret.
- The file and `secrets.toml` are read with a 16 MiB limit.
- A change made by someone else after the last check and before the rename is still lost. The window is the few microseconds between them, and no lock closes it, because an editor would not honour a lock.
- The crate is Unix only (Linux, macOS, the BSDs), as `fusenet` is: the writer keeps the file's mode, owner and inode.


## Sorting downloads

Set **Sort finished files** in **Settings > Downloads** or set `sort_format` under `[downloads]`. A pattern replaces the original path after cleanup. Leave it empty to keep the original directories and names. Downloads grabbed by the series and movie watchers keep their original names until import so episode numbers stay available.

| Field | Value |
| --- | --- |
| `{job}` | Job folder name |
| `{category}` | Category, or `default` for an uncategorized job or the CLI |
| `{stem}` | Original file name without its last extension |
| `{extension}` | Lowercase extension without its dot, or `none` |
| `{index}` | Position among the remaining files, starting at `01` |

For example, `"{extension}/{job} - {index}"` turns the first file `clip.MKV` of the job `Fjord` into `Fjord/mkv/Fjord - 01.MKV`. Paths use `/` and stay inside the job folder. Patterns allow up to eight components and 16 fields in 512 bytes. Two files with the same name get separate numbers. If a job stopped while publishing, restore the original rules before resuming it.

## Naming library files

**Episode name** and **Movie name** in **Settings > Downloads** control future imports. They leave the library folders and existing files in place. Each pattern names one file without its extension. Empty settings keep the original names. Custom patterns require real show, season and movie directories. The default naming mode continues to support libraries split across disks using directory links.

- Start `episode_format` with `{episode}` or `{series} - {episode}` so a restart can identify the video. For example, `"{episode} - {title} - {series} [{quality}]"` gives `S01E02 - Diversity Day - The Office (2005) [1080p WEB-DL].mkv`. The series field uses the folder name, `{season}` gives two digits and `{episode}` includes every episode in the video.
- Use `{movie}` for the movie folder name, or combine `{title}`, `{year}`, `{tmdb}` and `{quality}`. A missing year gives `unknown`. The movie title and ID come from the catalog.
- If a field is unusable or a long name would drop the episode number, the importer uses the original naming rule. A restart honors an existing placement claim even if the format changed.
