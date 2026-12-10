//! `scbw installer <installer.exe> <dir>`: sets up a game directory from Blizzard's free
//! StarCraft installer (`SC Classic Installer.exe`, StarCraft and Brood War 1.16.1). The
//! installer keeps its files in an MPQ archive appended to the program; this takes what the
//! game reads from it, without running it:
//! - `files\`: the four data archives (StarDat, BrooDat, StarCraft, BroodWar), patch.txt
//!   and the loose fonts (`font\`);
//! - `v1161\`: Patch_rt.mpq, storm.dll and StarCraft.exe (1.16.1: its volume table is read);
//! - `multimaps\`: the maps, as `maps\` (with their folders).
//!
//! `--short`: every name is a DOS 8.3 name, for DOS without a long file name driver. A
//! name that already is one is kept (in capitals); StarCraft.mpq and StarCraft.exe become
//! STARCRAF.MPQ / .EXE, as DOS cuts the names the game asks for; a map gets a name of its
//! own made from its long one, e.g. `(4)Blood Bath.scm` -> `(4)BLOOD.SCM`.

use crate::mpq::Mpq;
use std::collections::{HashMap, HashSet};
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

pub fn run(installer: &Path, dir: &Path, short: bool) -> io::Result<()> {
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
    let mut names = ShortNames::default();
    for (name, t) in &picked {
        let t = if short { names.path(t) } else { t.clone() };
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

/// The characters kept in a short name (DOS allows a few more).
fn short_char(c: char) -> Option<char> {
    let c = c.to_ascii_uppercase();
    (c.is_ascii_alphanumeric() || "()_-!#$%&@^{}~".contains(c)).then_some(c)
}

/// `name` as an 8.3 name, if it is one already (in capitals).
fn as_short(name: &str) -> Option<String> {
    let (base, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let ok = |s: &str, max: usize| s.len() <= max && s.chars().all(|c| short_char(c).is_some());
    (!base.is_empty() && ok(base, 8) && ok(ext, 3)).then(|| name.to_ascii_uppercase())
}

/// Short names for the paths written, unique in each directory.
#[derive(Default)]
struct ShortNames {
    /// (directory, long name) -> short name.
    given: HashMap<(String, String), String>,
    /// (directory, short name) taken.
    taken: HashSet<(String, String)>,
}

impl ShortNames {
    fn path(&mut self, path: &str) -> String {
        let mut out = String::new();
        for part in path.split('\\') {
            let short = self.name(&out, part);
            if !out.is_empty() {
                out.push('\\');
            }
            out.push_str(&short);
        }
        out
    }

    fn name(&mut self, dir: &str, long: &str) -> String {
        if let Some(s) = self.given.get(&(dir.to_string(), long.to_ascii_lowercase())) {
            return s.clone();
        }
        let (base, ext) = long.rsplit_once('.').unwrap_or((long, ""));
        let ext: String = ext.chars().filter_map(short_char).take(3).collect();
        let with_ext = |b: &str| if ext.is_empty() { b.to_string() } else { format!("{b}.{ext}") };
        let mut short = as_short(long).unwrap_or_else(|| {
            let b: String = base.chars().filter_map(short_char).take(8).collect();
            with_ext(if b.is_empty() { "_" } else { &b })
        });
        // Taken: the base ends in ~1, ~2, ...
        let b: String = base.chars().filter_map(short_char).collect();
        let mut i = 1;
        while self.taken.contains(&(dir.to_string(), short.clone())) {
            let tail = format!("~{i}");
            let keep: String = b.chars().take(8 - tail.len()).collect();
            short = with_ext(&format!("{keep}{tail}"));
            i += 1;
        }
        self.taken.insert((dir.to_string(), short.clone()));
        self.given.insert((dir.to_string(), long.to_ascii_lowercase()), short.clone());
        short
    }
}

#[cfg(test)]
mod tests {
    use super::{target, ShortNames};

    #[test]
    fn short_names() {
        let mut n = ShortNames::default();
        assert_eq!(n.path("StarDat.mpq"), "STARDAT.MPQ");
        assert_eq!(n.path("StarCraft.mpq"), "STARCRAF.MPQ");
        assert_eq!(n.path("font\\font16.fnt"), "FONT\\FONT16.FNT");
        assert_eq!(n.path("maps\\(4)Blood Bath.scm"), "MAPS\\(4)BLOOD.SCM");
        assert_eq!(n.path("maps\\(4)Blood Bath 2.scm"), "MAPS\\(4)BLO~1.SCM");
        assert_eq!(n.path("maps\\oldladder\\(2)Solar Station.scm"), "MAPS\\OLDLADDE\\(2)SOLAR.SCM");
        assert_eq!(n.path("maps\\oldladder\\(4)Opposing City States '98.scm"), "MAPS\\OLDLADDE\\(4)OPPOS.SCM");
    }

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
