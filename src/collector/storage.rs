//! Daily rotating JSONL writer with automatic background `.jsonl.gz` compression for completed UTC days
//! and configurable retention pruning (`STARS_COLLECTOR_KEEP_DAYS`, default 90 days).

use crate::limitoco::utc_day_str;
use anyhow::{Context, Result};
use flate2::{write::GzEncoder, Compression};
use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Default)]
pub struct CollectorFileInfo {
    pub kind: String,
    pub name: String,
    pub bytes: u64,
}

pub(super) struct DailyJsonlAppender {
    subdir: PathBuf,
    prefix: &'static str,
    cur_day: String,
    writer: Option<BufWriter<File>>,
}

impl DailyJsonlAppender {
    pub fn new(root: &Path, subdir_name: &str, prefix: &'static str) -> Self {
        let subdir = root.join(subdir_name);
        let _ = fs::create_dir_all(&subdir);
        Self {
            subdir,
            prefix,
            cur_day: String::new(),
            writer: None,
        }
    }

    fn ensure_day(&mut self, day: &str) -> Result<(&mut BufWriter<File>, bool)> {
        let rotated = !self.cur_day.is_empty() && self.cur_day != day;
        if self.writer.is_none() || self.cur_day != day {
            if let Some(mut old) = self.writer.take() {
                let _ = old.flush();
            }
            fs::create_dir_all(&self.subdir)?;
            let path = self.subdir.join(format!("{}_{}.jsonl", self.prefix, day));
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .with_context(|| format!("打开采集文件 {} 失败", path.display()))?;
            self.cur_day = day.to_string();
            self.writer = Some(BufWriter::with_capacity(64 * 1024, file));
        }
        Ok((self.writer.as_mut().expect("writer initialized"), rotated))
    }

    /// Append a single JSON record and flush immediately (used for real-time liquidation events).
    pub fn append_one<T: Serialize>(&mut self, ts_ms: i64, record: &T) -> Result<bool> {
        let day = utc_day_str(ts_ms);
        let (w, rotated) = self.ensure_day(&day)?;
        serde_json::to_writer(&mut *w, record)?;
        w.write_all(b"\n")?;
        w.flush()?;
        Ok(rotated)
    }

    /// Append a batch of JSON records and flush once at the end (used for 15s basis snapshots).
    pub fn append_batch<T: Serialize>(&mut self, ts_ms: i64, rows: &[T]) -> Result<bool> {
        if rows.is_empty() {
            return Ok(false);
        }
        let day = utc_day_str(ts_ms);
        let (w, rotated) = self.ensure_day(&day)?;
        for row in rows {
            serde_json::to_writer(&mut *w, row)?;
            w.write_all(b"\n")?;
        }
        w.flush()?;
        Ok(rotated)
    }
}

fn extract_day_from_filename<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = name.strip_prefix(prefix)?.strip_prefix('_')?;
    let day = rest
        .strip_suffix(".jsonl.gz")
        .or_else(|| rest.strip_suffix(".jsonl"))?;
    if day.len() == 10 && day.as_bytes()[4] == b'-' && day.as_bytes()[7] == b'-' {
        Some(day)
    } else {
        None
    }
}

/// Compress completed UTC days' raw `.jsonl` files into `.jsonl.gz`, prune files older than `keep_days`,
/// and return `(files_sorted_newest_first, total_bytes)`.
pub(super) fn maintain_and_scan_storage(
    root: &Path,
    today_utc: &str,
    min_keep_day_utc: &str,
) -> (Vec<CollectorFileInfo>, u64) {
    let mut files = Vec::new();
    let mut total_bytes = 0u64;

    for (subdir_name, prefix, kind_lbl) in [
        ("liquidations", "liq", "liq"),
        ("basis", "basis", "basis"),
    ] {
        let dir = root.join(subdir_name);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();

        for name in names {
            if name.contains(".tmp.") {
                continue;
            }
            let Some(day) = extract_day_from_filename(&name, prefix) else {
                continue;
            };
            let full_path = dir.join(&name);

            // 1. Prune expired archives older than retention window
            if day < min_keep_day_utc {
                let _ = fs::remove_file(&full_path);
                continue;
            }

            // 2. Compress finished UTC days (`day < today_utc`) from `.jsonl` -> `.jsonl.gz`
            if name.ends_with(".jsonl") && day < today_utc {
                let gz_name = format!("{name}.gz");
                let gz_path = dir.join(&gz_name);
                if compress_file_atomic(&full_path, &gz_path).is_ok() {
                    let _ = fs::remove_file(&full_path);
                    if let Ok(meta) = fs::metadata(&gz_path) {
                        total_bytes += meta.len();
                        files.push(CollectorFileInfo {
                            kind: kind_lbl.into(),
                            name: gz_name,
                            bytes: meta.len(),
                        });
                    }
                    continue;
                }
            }

            if let Ok(meta) = fs::metadata(&full_path) {
                total_bytes += meta.len();
                files.push(CollectorFileInfo {
                    kind: kind_lbl.into(),
                    name,
                    bytes: meta.len(),
                });
            }
        }
    }

    files.sort_by(|a, b| b.name.cmp(&a.name));
    (files, total_bytes)
}

fn compress_file_atomic(src: &Path, dst_gz: &Path) -> Result<()> {
    let in_file = File::open(src)?;
    let mut reader = BufReader::with_capacity(64 * 1024, in_file);
    let tmp = dst_gz.with_extension(format!("gz.tmp.{}", std::process::id()));
    {
        let out_file = File::create(&tmp)?;
        let mut enc = GzEncoder::new(BufWriter::with_capacity(64 * 1024, out_file), Compression::default());
        std::io::copy(&mut reader, &mut enc)?;
        let mut inner = enc.finish()?;
        inner.flush()?;
    }
    fs::rename(&tmp, dst_gz)?;
    Ok(())
}
