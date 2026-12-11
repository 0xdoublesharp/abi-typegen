//! Compare, update, and clean the same set of generated files.

use super::{GENERATED_TARGET_DIRS, is_generated_filename};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// TypeScript targets share the same ABI module in memory.
pub(super) type Files = BTreeMap<String, Rc<String>>;

pub(super) enum Change {
    Add,
    Modify,
    Rename(PathBuf),
}

impl Change {
    pub(super) fn status(&self) -> char {
        match self {
            Self::Add => 'A',
            Self::Modify => 'M',
            Self::Rename(_) => 'R',
        }
    }

    pub(super) fn write(self, path: &Path, content: &str) -> Result<()> {
        write_file(path, content, !matches!(self, Self::Add))?;
        // On APFS replacing an existing destination can keep its old spelling.
        if let Self::Rename(previous) = self {
            fs::rename(&previous, path).with_context(|| {
                format!(
                    "cannot rename '{}' to '{}'",
                    previous.display(),
                    path.display()
                )
            })?;
        }
        Ok(())
    }
}

pub(super) fn reject_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => {
            bail!("refusing to follow output symlink '{}'", path.display())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("cannot inspect '{}'", path.display())),
    }
}

/// Check every destination before changing any files. Compare bytes so a
/// truncated or non-UTF-8 file can be reported as modified and repaired.
pub(super) fn changes<'a>(
    out_dir: &Path,
    files: &'a Files,
    for_write: bool,
) -> Result<Vec<(Change, &'a str)>> {
    let mut changes = Vec::new();
    let mut previous_dir = None;
    let mut spellings = HashSet::new();
    for (name, content) in files {
        let (dir, leaf) = name.split_once('/').unwrap_or(("", name));
        if previous_dir != Some(dir) {
            if !dir.is_empty() {
                reject_symlink(&out_dir.join(dir))?;
            }
            spellings.clear();
            previous_dir = Some(dir);
        }
        let path = out_dir.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                changes.push((Change::Add, name.as_str()));
                continue;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read '{}'", path.display()));
            }
        };
        if !metadata.is_file() {
            bail!("cannot read '{}': expected a regular file", path.display());
        }
        // A successful metadata lookup alone cannot establish the filename's
        // exact spelling on a case-insensitive filesystem. Scan once per dir.
        if spellings.is_empty() {
            for entry in fs::read_dir(out_dir.join(dir))? {
                if let Ok(filename) = entry?.file_name().into_string() {
                    spellings.insert(filename);
                }
            }
        }
        let change = if !spellings.contains(leaf) {
            let old = spellings
                .iter()
                .find(|entry| entry.eq_ignore_ascii_case(leaf))
                .with_context(|| {
                    format!("cannot determine original name of '{}'", path.display())
                })?;
            Change::Rename(path.with_file_name(old))
        } else if metadata.len() != content.len() as u64
            || !matches_content(&path, content.as_bytes())
                .with_context(|| format!("cannot read '{}'", path.display()))?
        {
            Change::Modify
        } else {
            continue;
        };
        if for_write && metadata.permissions().readonly() {
            bail!("cannot write '{}': file is read-only", path.display());
        }
        changes.push((change, name.as_str()));
    }
    Ok(changes)
}

fn matches_content(path: &Path, content: &[u8]) -> std::io::Result<bool> {
    let mut file = File::open(path)?;
    let mut buffer = [0; 16 * 1024];
    for chunk in content.chunks(buffer.len()) {
        let part = &mut buffer[..chunk.len()];
        file.read_exact(part)?;
        if part != chunk {
            return Ok(false);
        }
    }
    Ok(file.read(&mut buffer[..1])? == 0)
}

// Some bindings have a language-specific preamble. Read only a small prefix
// of potential stale files, never an entire unrelated source file.
fn generated_header(path: &Path, name: &str) -> Result<bool> {
    let mut bytes = Vec::with_capacity(512);
    File::open(path)
        .and_then(|file| file.take(512).read_to_end(&mut bytes))
        .with_context(|| format!("cannot read '{}'", path.display()))?;
    let header = String::from_utf8_lossy(&bytes);
    let header = header.replace("\r\n", "\n");
    if name == "abi_typegen.h" {
        return Ok(
            header.starts_with("#ifndef ABI_TYPEGEN_RUNTIME_H\n#define ABI_TYPEGEN_RUNTIME_H\n")
        );
    }
    if name == "abi_typegen_q.c" {
        return Ok(header.starts_with(
            "/* q C extension. Build against the official KX k.h and abi_typegen.h.",
        ));
    }
    if name.ends_with(".ocaml.c") {
        return Ok(header.starts_with("#include <caml/mlvalues.h>\n")
            && header.contains("/* A rooted custom block owns the native result while OCaml allocations can raise."));
    }
    let header = header
        .strip_prefix("# frozen_string_literal: true\n\n")
        .or_else(|| header.strip_prefix("<?php\ndeclare(strict_types=1);\n\n"))
        .unwrap_or(&header);
    Ok(["//", "//!", "#", "/*", "(*", "*>", "/"]
        .iter()
        .any(|prefix| {
            header.strip_prefix(prefix).is_some_and(|line| {
                line.starts_with(" Auto-generated by abi-typegen.")
                    || line.starts_with(" Generated by abi-typegen.")
                    || line.starts_with(" Generated by abi-typegen:")
                    || line.starts_with(" Code generated by abi-typegen.")
            })
        }))
}

/// Inspect the flat and multi-target layouts, even when the selection has
/// switched from one to the other. Never follow links or recurse into a project.
pub(super) fn stale_files(out_dir: &Path, files: &Files) -> Result<Vec<String>> {
    let mut stale = Vec::new();
    scan_directory(out_dir, "", files, &mut stale)?;
    // On a case-insensitive volume the old spelling of a renamed contract
    // can refer to an expected file. Never unlink its replacement.
    if !stale.is_empty() {
        let expected: HashMap<_, _> = files
            .keys()
            .map(|name| (name.to_ascii_lowercase(), name))
            .collect();
        stale.retain(|name| {
            let Some(current) = expected.get(&name.to_ascii_lowercase()) else {
                return true;
            };
            !out_dir.join(current).exists()
                || out_dir.join(current).canonicalize().ok()
                    != out_dir.join(name).canonicalize().ok()
        });
    }
    stale.sort();
    Ok(stale)
}

fn scan_directory(dir: &Path, prefix: &str, files: &Files, stale: &mut Vec<String>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read '{}'", dir.display()));
        }
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let kind = entry.file_type()?;
        if kind.is_dir() && prefix.is_empty() && GENERATED_TARGET_DIRS.contains(&name) {
            scan_directory(&entry.path(), &format!("{name}/"), files, stale)?;
        } else if kind.is_file() && is_generated_filename(name) {
            let relative = format!("{prefix}{name}");
            if !files.contains_key(&relative) && generated_header(&entry.path(), name)? {
                stale.push(relative);
            }
        }
    }
    Ok(())
}

pub(super) fn clean(out_dir: &Path, stale: &[String]) -> Result<()> {
    let mut dirs = std::collections::BTreeSet::new();
    for name in stale {
        let path = out_dir.join(name);
        fs::remove_file(&path)
            .with_context(|| format!("cannot remove stale file '{}'", path.display()))?;
        println!("abi-typegen: removed stale file '{name}'");
        if let Some((dir, _)) = name.split_once('/') {
            dirs.insert(dir);
        }
    }
    for dir in dirs {
        let path = out_dir.join(dir);
        match fs::remove_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot remove '{}'", path.display()));
            }
        }
    }
    Ok(())
}

/// Stage each file beside its destination. A failed write leaves the old file
/// intact and replacing a hard link does not truncate its other names.
pub(super) fn write_file(path: &Path, content: &str, replace: bool) -> Result<()> {
    let parent = path.parent().context("output path has no parent")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::create_dir_all(parent).with_context(|| format!("cannot create '{}'", parent.display()))?;
    let write = || -> std::io::Result<()> {
        let existing = if replace {
            match fs::symlink_metadata(path) {
                Ok(metadata) if !metadata.is_file() || metadata.permissions().readonly() => {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                Ok(metadata) => Some(metadata.permissions()),
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let mut builder = tempfile::Builder::new();
        builder.prefix(".abi-typegen-");
        #[cfg(unix)]
        if existing.is_none() {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o666));
        }
        let mut temp = builder.tempfile_in(parent)?;
        temp.write_all(content.as_bytes())?;
        if let Some(permissions) = existing {
            temp.as_file().set_permissions(permissions)?;
        }
        if replace {
            temp.persist(path)?;
        } else {
            temp.persist_noclobber(path)?;
        }
        Ok(())
    };
    write().with_context(|| format!("cannot write '{}'", path.display()))
}
