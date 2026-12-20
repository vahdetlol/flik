use crate::history::History;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[derive(serde::Serialize)]
struct Row {
    unix_ms: u128,
    cpu_percent: Option<f32>,
    memory_percent: Option<f32>,
    gpu_peak_percent: Option<f32>,
    download_bytes_per_second: Option<f32>,
    upload_bytes_per_second: Option<f32>,
}

pub fn save(history: &History, folder: &str, json: bool) -> io::Result<String> {
    let captured = Instant::now();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let ext = if json { "json" } else { "csv" };
    let path = Path::new(folder).join(format!("flik-{}.{ext}", now.as_millis()));
    let rows = history.iter().map(|p| {
        let [rx, tx] = p.total_rates();
        Row {
            unix_ms: now
                .saturating_sub(captured.saturating_duration_since(p.sampled_at))
                .as_millis(),
            cpu_percent: p.cpu_percent,
            memory_percent: p.memory_percent,
            gpu_peak_percent: p.peak_gpu(),
            download_bytes_per_second: rx,
            upload_bytes_per_second: tx,
        }
    });
    let mut out = Vec::new();
    if json {
        serde_json::to_writer(&mut out, &rows.collect::<Vec<_>>())?;
    } else {
        writeln!(
            out,
            "unix_ms,cpu_percent,memory_percent,gpu_peak_percent,download_bytes_per_second,upload_bytes_per_second"
        )?;
        for r in rows {
            write!(out, "{}", r.unix_ms)?;
            for v in [
                r.cpu_percent,
                r.memory_percent,
                r.gpu_peak_percent,
                r.download_bytes_per_second,
                r.upload_bytes_per_second,
            ] {
                write!(out, ",")?;
                if let Some(v) = v {
                    write!(out, "{v}")?;
                }
            }
            writeln!(out)?;
        }
    }
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)?;
    if let Err(e) = file.write_all(&out).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(path.display().to_string())
}
