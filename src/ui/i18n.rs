use std::cell::Cell;

thread_local! {static TURKISH: Cell<bool> = const { Cell::new(false) };}

pub fn set(value: bool) {
    TURKISH.set(value);
}
pub fn turkish() -> bool {
    TURKISH.get()
}

pub fn tr(key: &str) -> &str {
    if !turkish() {
        return key;
    }
    match key {
        "Font" => "Yazı tipi",
        "Default" => "Varsayılan",
        "Import font…" => "Yazı tipi içe aktar…",
        "Reset font" => "Yazı tipini sıfırla",
        "Font error" => "Yazı tipi hatası",
        _ => key,
    }
}
