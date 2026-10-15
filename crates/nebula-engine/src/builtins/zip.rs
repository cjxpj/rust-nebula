//! ZIP 压缩类内置函数。

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::reg;
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::value::Value;

pub fn register() {
    // ZIP压缩 <源文件夹> <目标zip路径>
    reg("ZIP压缩", 2, false, zip_compress);
    // ZIP解压 <zip路径> <目标目录>
    reg("ZIP解压", 2, false, zip_decompress);
}

fn zip_compress(d: &mut DicInputs) -> Result<Value> {
    let src = d.inputs.string(1);
    let dest = d.inputs.string(2);
    let ok = do_zip(&src, &dest);
    Ok(Value::Str(if ok { "true" } else { "false" }.to_string()))
}

fn zip_decompress(d: &mut DicInputs) -> Result<Value> {
    let src = d.inputs.string(1);
    let dest = d.inputs.string(2);
    let ok = do_unzip(&src, &dest);
    Ok(Value::Str(if ok { "true" } else { "false" }.to_string()))
}

/// 递归压缩文件夹为 ZIP。
fn do_zip(src: &str, dest: &str) -> bool {
    let root = Path::new(src);
    let file = match File::create(dest) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let result = if root.is_dir() {
        add_dir(&mut writer, root, root, opts)
    } else {
        Ok(())
    };

    if result.is_err() {
        return false;
    }
    writer.finish().is_ok()
}

fn add_dir(
    writer: &mut ZipWriter<File>,
    root: &Path,
    cur: &Path,
    opts: SimpleFileOptions,
) -> io::Result<()> {
    for entry in std::fs::read_dir(cur)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            add_dir(writer, root, &path, opts)?;
        } else {
            let rel: PathBuf = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_path_buf();
            let name = rel.to_string_lossy().replace('\\', "/");
            writer
                .start_file(name, opts)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
            let mut f = File::open(&path)?;
            io::copy(&mut f, writer)?;
        }
    }
    Ok(())
}

/// 解压 ZIP 到目标目录（含 Zip Slip 防护）。
fn do_unzip(src: &str, dest: &str) -> bool {
    let file = match File::open(src) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut archive = match ZipArchive::new(file) {
        Ok(a) => a,
        Err(_) => return false,
    };
    let dest_root = Path::new(dest);

    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(_) => return false,
        };
        let out_rel = match entry.enclosed_name() {
            Some(p) => p.to_path_buf(),
            None => return false,
        };
        let out_path = dest_root.join(out_rel);

        if entry.is_dir() {
            if std::fs::create_dir_all(&out_path).is_err() {
                return false;
            }
            continue;
        }
        if let Some(parent) = out_path.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return false;
            }
        }
        let mut out = match File::create(&out_path) {
            Ok(f) => f,
            Err(_) => return false,
        };
        if io::copy(&mut entry, &mut out).is_err() {
            return false;
        }
    }
    true
}
