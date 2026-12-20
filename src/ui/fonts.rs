use super::{i18n::tr, theme::palette};
use egui::{Context, FontData, FontDefinitions, FontFamily, Ui};
use skrifa::{FontRef, MetadataProvider, raw::TableProvider, string::StringId};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};

fn font_path() -> io::Result<PathBuf> {
    Ok(crate::config::config_dir()?.join("flik/custom.font"))
}

struct CustomFont {
    name: String,
    data: FontData,
    monospace: bool,
}

impl CustomFont {
    fn read(path: &Path) -> io::Result<Self> {
        const LIMIT: u64 = 64 * 1024 * 1024;
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let font = FontRef::from_index(&bytes, 0).map_err(|_| io::ErrorKind::InvalidData)?;
        let head = font.head().map_err(|_| io::ErrorKind::InvalidData)?;
        if head.units_per_em() == 0
            || font.hhea().is_err()
            || font.charmap().mappings().next().is_none()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let name = font
            .localized_strings(StringId::FAMILY_NAME)
            .english_or_first()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "Custom".into());
        let monospace = font.post().is_ok_and(|post| post.is_fixed_pitch() != 0);
        Ok(Self {
            name,
            data: FontData::from_owned(bytes),
            monospace,
        })
    }

    fn save(&self) -> io::Result<()> {
        let path = font_path()?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(self.data.bytes())?;
        tmp.persist(path)?;
        Ok(())
    }

    fn install(self, ctx: &Context) -> String {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert("custom".into(), Arc::new(self.data));
        for (family, names) in &mut fonts.families {
            // Keep fixed-width numbers aligned when importing a proportional face.
            let index = usize::from(*family == FontFamily::Monospace && !self.monospace);
            names.insert(index, "custom".into());
        }
        ctx.set_fonts(fonts);
        ctx.request_repaint();
        self.name
    }
}

#[derive(Default)]
pub struct Fonts {
    active: Option<String>,
    error: Option<io::Error>,
    picker: Option<JoinHandle<Option<io::Result<CustomFont>>>>,
}

impl Fonts {
    pub fn load(&mut self, ctx: &Context) {
        ctx.add_font_provider(Arc::new(
            egui_system_font_provider::SystemFontProvider::new(),
        ));
        match font_path().and_then(|path| CustomFont::read(&path)) {
            Ok(font) => self.active = Some(font.install(ctx)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => self.error = Some(e),
        }
    }

    pub fn poll(&mut self, ctx: &Context) {
        let Some(picker) = &self.picker else { return };
        if !picker.is_finished() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let result = self
            .picker
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Some(Err(io::Error::other("File dialog failed"))));
        if let Some(result) = result {
            self.import(ctx, result);
        }
    }

    fn import(&mut self, ctx: &Context, result: io::Result<CustomFont>) {
        match result.and_then(|font| {
            font.save()?;
            Ok(font)
        }) {
            Ok(font) => {
                self.active = Some(font.install(ctx));
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn reset(&mut self, ctx: &Context) {
        self.picker = None;
        match font_path().and_then(fs::remove_file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => self.error = Some(e),
            _ => {
                self.active = None;
                self.error = None;
                ctx.set_fonts(FontDefinitions::default());
                ctx.request_repaint();
            }
        }
    }

    pub fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Font"));
            ui.strong(self.active.as_deref().unwrap_or(tr("Default")));
            if ui
                .add_enabled(self.picker.is_none(), egui::Button::new(tr("Import font…")))
                .clicked()
            {
                self.picker = Some(thread::spawn(|| {
                    rfd::FileDialog::new()
                        .add_filter("TTF / OTF", &["ttf", "otf"])
                        .pick_file()
                        .map(|path| CustomFont::read(&path))
                }));
                ui.ctx().request_repaint();
            }
            if (self.active.is_some() || self.error.is_some())
                && ui.button(tr("Reset font")).clicked()
            {
                self.reset(ui.ctx());
            }
        });
        ui.label("Aa Ğğ İı Şş 0123   ↑ ↓ → ✓ ⚠ ♥ 😀 🚀");
        if let Some(e) = &self.error {
            ui.colored_label(palette().error, format!("{} — {e}", tr("Font error")));
        }
    }
}
