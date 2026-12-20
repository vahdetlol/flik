use egui_winit::winit::event_loop::EventLoopProxy;
use ksni::{blocking::TrayMethods, menu::StandardItem};
use std::{fs, io, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

pub enum Event {
    Refresh,
    Toggle,
    Quit,
    Offline,
}

pub struct Tray {
    proxy: EventLoopProxy<Event>,
    turkish: bool,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "flik".into()
    }
    fn title(&self) -> String {
        "Flik".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let data = crate::ui::ICON
            .chunks_exact(4)
            .flat_map(|p| [p[3], p[0], p[1], p[2]])
            .collect();
        vec![ksni::Icon {
            width: 64,
            height: 64,
            data,
        }]
    }
    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.proxy.send_event(Event::Toggle);
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        let _ = self.proxy.send_event(Event::Offline);
        false
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: if self.turkish {
                    "Göster / gizle"
                } else {
                    "Show / hide"
                }
                .into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.proxy.send_event(Event::Toggle);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if self.turkish { "Çıkış" } else { "Quit" }.into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.proxy.send_event(Event::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub type Handle = ksni::blocking::Handle<Tray>;
pub fn start(proxy: EventLoopProxy<Event>, turkish: bool) -> Result<Handle, ksni::Error> {
    Tray { proxy, turkish }.spawn()
}

fn startup_path() -> io::Result<PathBuf> {
    Ok(crate::config::config_dir()?.join("autostart/flik.desktop"))
}

const MARKER: &str = "X-Flik-Managed=true";
pub fn autostart() -> io::Result<bool> {
    match fs::read_to_string(startup_path()?) {
        Ok(s) if s.lines().any(|line| line == MARKER) => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Existing flik.desktop is managed externally",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn set_autostart(enabled: bool) -> io::Result<()> {
    if autostart()? == enabled {
        return Ok(());
    }
    let path = startup_path()?;
    if !enabled {
        return fs::remove_file(path);
    }
    let exe = std::env::current_exe()?
        .into_os_string()
        .into_string()
        .map_err(|_| io::ErrorKind::InvalidData)?;
    if exe.contains(['\n', '\r']) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut escaped = String::new();
    for c in exe.chars() {
        if matches!(c, '"' | '$' | '\x60' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let escaped = escaped.replace('\\', "\\\\").replace('%', "%%");
    fs::create_dir_all(path.parent().unwrap())?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    if let Err(e) = writeln!(
        file,
        "[Desktop Entry]\nType=Application\nName=Flik\nExec=\"{escaped}\"\nIcon=flik\n{MARKER}"
    ) {
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}
