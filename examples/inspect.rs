//! 离线验收入口，默认仅输出清单，--json 将文档写到标准输出。
use openidea_apifox_sync::scan::{self, Files};
use std::{env, fs, path::PathBuf};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env::args().nth(1).ok_or("请指定源码目录")?).canonicalize()?;
    let mut files = Files::new();
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = path
                .strip_prefix(&root)?
                .to_string_lossy()
                .replace('\\', "/");
            if entry.file_type()?.is_dir() && scan::supported(&format!("{name}/index.py")) {
                dirs.push(path);
            } else if entry.file_type()?.is_file() && scan::supported(&name) {
                files.insert(name, fs::read_to_string(path)?);
            }
        }
    }
    let result = scan::scan(&files, "");
    for warning in result.warnings.iter().chain(&result.notes) {
        eprintln!("{warning}");
    }
    let all: Vec<_> = result.routes.iter().collect();
    if env::args().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&result.document(&all)?)?);
    } else {
        for r in &all {
            println!("{}  {}:{}", r.key(), r.file, r.line + 1);
        }
        let doc = result.document(&all)?;
        println!(
            "{} operations, {} paths, {} schemas, {} warnings",
            all.len(),
            doc["paths"].as_object().unwrap().len(),
            doc["components"]["schemas"].as_object().unwrap().len(),
            result.warnings.len() + result.notes.len()
        );
    }
    Ok(())
}
