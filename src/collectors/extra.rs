use std::{collections::HashMap, fs, process::Command, time::Instant};

pub struct System {
    pub os: String,
    pub host: String,
    pub kernel: String,
    pub model: String,
    pub uptime: u64,
    pub batteries: Vec<Battery>,
}
pub struct Battery {
    pub name: String,
    pub status: String,
    pub percent: Option<f32>,
    pub watts: Option<f64>,
    pub wh: Option<f64>,
    pub full: Option<f64>,
}

pub fn system() -> System {
    let read = |p: &str| fs::read_to_string(p).unwrap_or_default().trim().to_owned();
    let os = read("/etc/os-release")
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .unwrap_or("Linux")
        .trim_matches('"')
        .to_owned();
    let mut batteries = Vec::new();
    for entry in fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
    {
        let attr = |key: &str| {
            fs::read_to_string(entry.path().join(key))
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        if attr("type") != "Battery" || attr("scope") == "Device" || attr("present") == "0" {
            continue;
        }
        let number = |key: &str| attr(key).parse::<f64>().ok().filter(|v| v.is_finite());
        let micro = |key: &str| number(key).map(|v| v / 1e6);
        let voltage = micro("voltage_now");
        let watts = micro("power_now")
            .or_else(|| Some(micro("current_now")? * voltage?))
            .map(f64::abs);
        let energy = |key: &str| {
            micro(&format!("energy_{key}")).or_else(|| {
                Some(micro(&format!("charge_{key}"))? * micro("voltage_min_design").or(voltage)?)
            })
        };
        let wh = energy("now");
        let full = energy("full");
        let percent = number("capacity")
            .or_else(|| Some(100.0 * wh? / full.filter(|v| *v > 0.0)?))
            .map(|p| p.clamp(0., 100.) as f32);
        batteries.push(Battery {
            name: entry.file_name().to_string_lossy().into_owned(),
            status: attr("status"),
            percent,
            watts,
            wh,
            full,
        });
    }
    System {
        os,
        host: read("/proc/sys/kernel/hostname"),
        kernel: read("/proc/sys/kernel/osrelease"),
        model: read("/sys/class/dmi/id/product_name"),
        uptime: read("/proc/uptime")
            .split('.')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or_default(),
        batteries,
    }
}

fn command(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new("timeout")
        .args(["-k", "1", "8", program])
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("timeout · {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} · {} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(500)
                .collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn containers(engine: &str) -> Result<Vec<[String; 6]>, String> {
    let raw = command(
        engine,
        &[
            "stats",
            "--no-stream",
            "--format",
            "{{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.NetIO}}\t{{.BlockIO}}\t{{.PIDs}}",
        ],
    )?;
    raw.lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            line.split('\t')
                .map(str::to_owned)
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| line.to_string())
        })
        .collect()
}

pub struct Tcp {
    at: Instant,
    sockets: HashMap<(u32, String), [u64; 2]>,
    pub rates: Vec<(u32, [f64; 2])>,
    pub baseline: bool,
}

pub fn tcp(previous: Option<&Tcp>) -> Result<Tcp, String> {
    // ss -O keeps the extended TCP counters on the same line as the owner.
    let raw = command("ss", &["-HOnteip"])?;
    let at = Instant::now();
    let mut sockets = HashMap::new();
    let mut totals = HashMap::<u32, [f64; 2]>::new();
    for line in raw.lines() {
        let Some(owner) = line.split_once("users:((").map(|p| p.1) else {
            continue;
        };
        let Some((_, pid)) = owner.rsplit_once(",pid=") else {
            continue;
        };
        let Some(pid) = pid.split(',').next().and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let field = |key: &str| {
            line.split_ascii_whitespace()
                .find_map(|f| f.strip_prefix(key))
        };
        let Some(cookie) = field("sk:") else { continue };
        let counters = ["bytes_received:", "bytes_sent:"].map(|k| {
            field(k)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or_default()
        });
        let key = (pid, cookie.to_owned());
        if let Some(old) = previous
            && let Some(before) = old.sockets.get(&key)
        {
            let sum = totals.entry(pid).or_default();
            for i in 0..2 {
                sum[i] += counters[i].saturating_sub(before[i]) as f64
                    / at.duration_since(old.at).as_secs_f64().max(0.001);
            }
        }
        sockets.insert(key, counters);
    }
    let mut rates: Vec<_> = totals.into_iter().collect();
    rates.sort_unstable_by(|(_, a), (_, b)| (b[0] + b[1]).total_cmp(&(a[0] + a[1])));
    Ok(Tcp {
        at,
        sockets,
        rates,
        baseline: previous.is_none(),
    })
}
