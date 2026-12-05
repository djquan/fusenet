//! The number formats of SABnzbd's answers, each as `sabnzbd.misc` writes it.

const UNITS: [&str; 6] = ["", "K", "M", "G", "T", "P"];

/// `to_units`: a count of bytes in 1024s with the letter of its size, and one decimal from M up.
/// `608 K`, `1.5 M`, `44.5 G`, and a bare `512` below a K.
pub fn units(bytes: u64) -> String {
    scaled(bytes, "")
}

/// `to_units(n, "B")`: as [`units`], with the B the queue sizes carry. `300 KB`, `512 B`.
pub fn units_b(bytes: u64) -> String {
    scaled(bytes, "B")
}

fn scaled(bytes: u64, postfix: &str) -> String {
    let exponent = if bytes < 1024 {
        0
    } else {
        ((63 - bytes.leading_zeros()) / 10).min(5) as usize
    };
    let value = bytes as f64 / (1u64 << (10 * exponent)) as f64;
    if exponent == 0 && postfix.is_empty() {
        return format!("{value:.0}");
    }
    let decimals = usize::from(exponent > 1);
    format!("{value:.decimals$} {}{postfix}", UNITS[exponent])
}

/// `"%.2f"` of the size in GiB, the disk space fields: `44.49`.
pub fn gib2(bytes: u64) -> String {
    format!("{:.2}", bytes as f64 / (1u64 << 30) as f64)
}

/// `calc_age`: whole days when there are any, else whole hours, else whole minutes. `1116d`,
/// `5h`, `12m`. The uptime of `fullstatus` is one.
pub fn age(seconds: u64) -> String {
    let days = seconds / 86_400;
    let rest = seconds % 86_400;
    if days > 0 {
        format!("{days}d")
    } else if rest >= 3_600 {
        format!("{}h", rest / 3_600)
    } else {
        format!("{}m", rest / 60)
    }
}

/// `"%.2f"` of the size in MiB, the sizes of a queue slot: `0.29`.
pub fn mb2(bytes: u64) -> String {
    format!("{:.2}", bytes as f64 / (1u64 << 20) as f64)
}

/// `format_time_left`: `H:MM:SS`, and `D:HH:MM:SS` from a whole day on. Nothing left is `0:00:00`.
pub fn time_left(seconds: u64) -> String {
    let (days, hours) = (seconds / 86_400, seconds / 3_600 % 24);
    let (minutes, seconds) = (seconds / 60 % 60, seconds % 60);
    if days > 0 {
        format!("{days}:{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

/// The whole percent `done` is of `total`, as text: `0` for a job that has no size.
pub fn percent(done: u64, total: u64) -> String {
    if total == 0 {
        return "0".to_owned();
    }
    (u128::from(done.min(total)) * 100 / u128::from(total)).to_string()
}

/// `"%.2f"` of a rate in KiB a second: `1536.00`.
pub fn kb_per_sec(bytes_per_second: u64) -> String {
    format!("{:.2}", bytes_per_second as f64 / 1024.0)
}
