//! Read independent contracts concurrently, delivering results in discovery order.

use abi_typegen_core::{parser::parse_artifact, types::ContractIr};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;
use std::thread;

fn read(name: &str, path: &Path) -> Result<ContractIr> {
    let json = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read artifact '{}'", path.display()))?;
    parse_artifact(name, &json)
        .with_context(|| format!("cannot parse artifact '{}'", path.display()))
}

/// Visit each contract once. An import supplies its own validated contract and
/// tolerates unreadable neighbors, while ordinary commands stop on the first error.
pub(super) fn visit<'a>(
    files: &'a [(String, PathBuf)],
    mut fetched: Option<ContractIr>,
    mut consume: impl FnMut(&'a str, ContractIr) -> Result<()>,
) -> Result<()> {
    // Avoid thread startup on small projects and keep import diagnostics serial.
    if fetched.is_none()
        && files.len() >= 8
        && thread::available_parallelism().is_ok_and(|n| n.get() > 1)
    {
        return visit_parallel(files, consume);
    }

    let importing = fetched.is_some();
    for (name, path) in files {
        let ir = match fetched.take_if(|ir| ir.name == *name) {
            Some(ir) => ir,
            None => match read(name, path) {
                Ok(ir) => ir,
                Err(error) if importing => {
                    eprintln!("abi-typegen: skipping '{name}': {error:#}");
                    continue;
                }
                Err(error) => return Err(error),
            },
        };
        consume(name, ir)?;
    }
    Ok(())
}

fn visit_parallel<'a>(
    files: &'a [(String, PathBuf)],
    mut consume: impl FnMut(&'a str, ContractIr) -> Result<()>,
) -> Result<()> {
    thread::scope(|scope| {
        // Even and odd readers each hold at most one pending contract. Dropping
        // the receivers on an early return unblocks both before the scope joins.
        let readers = [0, 1].map(|start| {
            let (send, recv) = sync_channel(0);
            thread::Builder::new()
                .spawn_scoped(scope, move || {
                    for (name, path) in files.iter().skip(start).step_by(2) {
                        if send.send(read(name, path)).is_err() {
                            break;
                        }
                    }
                })
                .ok()
                .map(|_| recv)
        });
        for ((name, path), reader) in files.iter().zip(readers.iter().cycle()) {
            let ir = match reader {
                Some(reader) => reader.recv().context("artifact reader stopped")??,
                // A system thread limit must not prevent generation.
                None => read(name, path)?,
            };
            consume(name, ir)?;
        }
        Ok(())
    })
}
