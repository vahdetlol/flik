use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    Dark,
    Black,
    Light,
    System,
    Catppuccin,
    Nord,
    Gruvbox,
    Custom,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Page {
    #[default]
    Overview,
    Cpu,
    Memory,
    Gpu,
    Disks,
    Network,
    Processes,
    Sensors,
    System,
    Containers,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub turkish: bool,
    pub tray: bool,
    pub thresholds: [u8; 3],
    pub warning_color: [u8; 3],
    pub error_color: [u8; 3],
    pub theme: Theme,
    pub background: [u8; 3],
    pub foreground: [u8; 3],
    pub accent: [u8; 3],
    pub memory_color: [u8; 3],
    pub gpu_color: [u8; 3],
    pub refresh_ms: u32,
    pub history_seconds: u32,
    pub fahrenheit: bool,
    pub rates_in_bits: bool,
    pub compact: bool,
    pub grid: bool,
    pub show_cores: bool,
    pub panels: [bool; 6],
    pub panel_order: [usize; 6],
    pub process_columns: [bool; 8],
    pub startup: Page,
    pub process_tree: bool,
    pub process_commands: bool,
    pub process_sort_column: usize,
    pub descending: bool,
    pub window_size: [u32; 2],
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            turkish: false,
            tray: false,
            thresholds: [0; 3],
            warning_color: [240, 188, 113],
            error_color: [255, 143, 142],
            theme: Theme::Dark,
            background: [20, 23, 28],
            foreground: [231, 236, 242],
            accent: [105, 218, 187],
            memory_color: [126, 184, 252],
            gpu_color: [192, 162, 247],
            refresh_ms: 1000,
            history_seconds: 60,
            fahrenheit: false,
            rates_in_bits: false,
            compact: false,
            grid: true,
            show_cores: true,
            panels: [true; 6],
            panel_order: [0, 1, 2, 3, 4, 5],
            process_columns: [true; 8],
            startup: Page::Overview,
            process_tree: true,
            process_commands: false,
            process_sort_column: 2,
            descending: true,
            window_size: [1120, 700],
        }
    }
}

impl Preferences {
    fn validate(&self) -> io::Result<()> {
        let mut order = self.panel_order;
        order.sort_unstable();
        if self.thresholds.iter().any(|&v| v > 100)
            || order != [0, 1, 2, 3, 4, 5]
            || !(250..=10000).contains(&self.refresh_ms)
            || !(30..=3600).contains(&self.history_seconds)
            || !(480..=16384).contains(&self.window_size[0])
            || !(340..=16384).contains(&self.window_size[1])
            || self.process_sort_column > self.process_columns.len()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Setting outside allowed range",
            ));
        }
        Ok(())
    }

    pub fn sampling(&self) -> Config {
        Config {
            thresholds: self.thresholds,
            turkish: self.turkish,
            refresh_interval: Duration::from_millis(self.refresh_ms.into()),
            history_duration: Duration::from_secs(self.history_seconds.into()),
            history_capacity: (self.history_seconds * 1000).div_ceil(self.refresh_ms) as usize,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub thresholds: [u8; 3],
    pub turkish: bool,
    pub refresh_interval: Duration,
    pub history_duration: Duration,
    pub history_capacity: usize,
}

impl Config {
    pub fn validate(&self) -> io::Result<()> {
        if self.refresh_interval.is_zero() || self.history_capacity == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }
}

pub fn config_dir() -> io::Result<PathBuf> {
    let absolute = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No configuration directory"))?;
    Ok(base)
}

fn config_path() -> io::Result<PathBuf> {
    Ok(config_dir()?.join("flik/config.toml"))
}

fn load(path: &Path) -> io::Result<Option<Preferences>> {
    let file = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let mut text = String::new();
    file.take(65537).read_to_string(&mut text)?;
    if text.len() > 65536 || text.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Empty or oversized configuration",
        ));
    }
    let mut settings: toml::Table =
        toml::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    // Older configurations stored Memory immediately after CPU. Name is
    // counted in the sort index but omitted from the visibility flags.
    if let Some(columns) = settings
        .get_mut("process_columns")
        .and_then(|v| v.as_array_mut())
        && columns.len() == 7
    {
        columns.insert(2, toml::Value::Boolean(true));
        if let Some(toml::Value::Integer(index)) = settings.get_mut("process_sort_column")
            && *index >= 3
        {
            *index = index.saturating_add(1);
        }
    }
    let prefs: Preferences = settings
        .try_into()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    prefs.validate()?;
    Ok(Some(prefs))
}

fn save(path: &Path, prefs: &Preferences) -> io::Result<()> {
    prefs.validate()?;
    let text = toml::to_string_pretty(prefs).map_err(io::Error::other)?;
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    // Exclusive creation never follows a pre-existing temporary symlink.
    let (tmp, mut file) = (0..32)
        .find_map(|n| {
            let tmp = dir.join(format!(".config.{}.{n}.tmp", std::process::id()));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
            {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                result => Some(result.map(|file| (tmp, file))),
            }
        })
        .ok_or(io::ErrorKind::AlreadyExists)??;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    File::open(dir)?.sync_all()
}

/// Load before opening the viewport. Disk writes and their debounce run off the UI.
pub struct Store {
    pub error: Option<String>,
    pub protected: bool,
    changes: mpsc::Sender<Preferences>,
    results: mpsc::Receiver<io::Result<()>>,
}

impl Store {
    pub fn open<'scope>(
        scope: &'scope thread::Scope<'scope, '_>,
        notify: impl Fn() + Send + 'scope,
        loaded: io::Result<Option<Preferences>>,
    ) -> io::Result<Self> {
        let protected = loaded.is_err();
        let error = loaded.err().map(|e| format!("Using defaults · {e}"));
        let (changes, updates) = mpsc::channel();
        let (reply, results) = mpsc::channel();
        thread::Builder::new()
            .name("flik-settings".into())
            .spawn_scoped(scope, move || {
                let mut had_error = protected;
                while let Ok(mut prefs) = updates.recv() {
                    // On shutdown recv_timeout disconnects immediately. Flush the last change.
                    while let Ok(next) = updates.recv_timeout(Duration::from_millis(350)) {
                        prefs = next;
                    }
                    let result = config_path().and_then(|path| save(&path, &prefs));
                    if let Err(e) = &result {
                        eprintln!("Flik settings: {e}");
                    }
                    // A successful save only changes the UI when clearing an error.
                    let changed = result.is_err() || had_error;
                    had_error = result.is_err();
                    if changed && reply.send(result).is_ok() {
                        notify();
                    }
                }
            })?;
        Ok(Self {
            error,
            protected,
            changes,
            results,
        })
    }

    pub fn read() -> io::Result<Option<Preferences>> {
        config_path().and_then(|path| load(&path))
    }

    pub fn queue(&mut self, prefs: Preferences) {
        if !self.protected && self.changes.send(prefs).is_err() {
            self.error = Some("Settings worker unavailable".into());
        }
    }

    pub fn poll(&mut self) {
        while let Ok(result) = self.results.try_recv() {
            self.error = result
                .err()
                .map(|e| format!("Could not save settings · {e}"));
        }
    }
}
