//! `scbw installer <installer.exe> <dir>`: sets up a game directory from Blizzard's free
//! StarCraft installer (`SC Classic Installer.exe`, StarCraft and Brood War 1.16.1). The
//! installer keeps its files in an MPQ archive appended to the program; this takes what the
//! game reads from it, without running it:
//! - `files\`: the four data archives (StarDat, BrooDat, StarCraft, BroodWar), patch.txt
//!   and the loose fonts (`font\`);
//! - `v1161\`: Patch_rt.mpq, storm.dll and StarCraft.exe (1.16.1: its volume table is read);
//! - `multimaps\`: the maps, as `maps\` (with their folders).

use crate::mpq::Mpq;
use std::io;
use std::path::Path;

/// Where an installer entry goes in the game directory (backslash-separated), if it is kept.
fn target(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let file = |prefix: &str| lower.strip_prefix(prefix).map(|_| name[prefix.len()..].to_string());
    if let Some(rest) = file("files\\") {
        let r = rest.to_ascii_lowercase();
        let data = ["stardat.mpq", "broodat.mpq", "starcraft.mpq", "broodwar.mpq", "patch.txt"];
        return (data.contains(&r.as_str()) || r.starts_with("font\\")).then_some(rest);
    }
    if let Some(rest) = file("v1161\\") {
        let r = rest.to_ascii_lowercase();
        return ["patch_rt.mpq", "storm.dll", "starcraft.exe"].contains(&r.as_str()).then_some(rest);
    }
    file("multimaps\\").map(|rest| format!("maps\\{rest}"))
}

pub fn run(installer: &Path, dir: &Path) -> io::Result<()> {
    let m = Mpq::open(installer)?;
    let list = m.read("(listfile)").map_err(|_| io::Error::other("no file list: not the StarCraft installer?"))?;
    let names: Vec<String> = String::from_utf8_lossy(&list).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    let picked: Vec<(&String, String)> = names.iter().filter_map(|n| target(n).map(|t| (n, t))).collect();
    // The files the game cannot start without.
    for need in ["StarDat.mpq", "BrooDat.mpq", "Patch_rt.mpq", "storm.dll", "StarCraft.exe"] {
        if !picked.iter().any(|(_, t)| t.eq_ignore_ascii_case(need)) {
            return Err(io::Error::other(format!("{} has no {need}: not the StarCraft 1.16.1 installer?", installer.display())));
        }
    }
    let (mut n, mut bytes) = (0usize, 0u64);
    for (name, t) in &picked {
        let out = dir.join(t.replace('\\', "/"));
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let data = m.read(name).map_err(|e| io::Error::other(format!("{name}: {e}")))?;
        std::fs::write(&out, &data)?;
        n += 1;
        bytes += data.len() as u64;
        if data.len() > 1 << 20 {
            eprintln!("{} ({} MB)", t, data.len() >> 20);
        }
    }
    eprintln!("{n} files, {} MB, in {}", bytes >> 20, dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::target;

    #[test]
    fn targets() {
        assert_eq!(target("files\\StarDat.mpq").as_deref(), Some("StarDat.mpq"));
        assert_eq!(target("files\\font\\font16.fnt").as_deref(), Some("font\\font16.fnt"));
        assert_eq!(target("files\\StarEdit.exe"), None);
        assert_eq!(target("v1161\\storm.dll").as_deref(), Some("storm.dll"));
        assert_eq!(target("v1161\\standard.snp"), None);
        assert_eq!(target("v1161\\patch.txt"), None);
        assert_eq!(target("multimaps\\BroodWar\\(2)Astral Balance.scm").as_deref(), Some("maps\\BroodWar\\(2)Astral Balance.scm"));
    }
}
