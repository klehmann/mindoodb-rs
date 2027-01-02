#!/usr/bin/env python3
"""Compiles every snippet of the guide for Rust, each as a function of its own. What it does not make itself (`team`, `db` ..) is
a parameter. Nothing runs: python3 sdks/rust_snippets.py"""
import os, re, subprocess, sys
from pathlib import Path

from guide import guide

ROOT = Path(__file__).resolve().parent.parent
AT = ROOT / 'build/try/rust-guide'
HEAD = '''#![allow(unused, clippy::all)]
use mindoodb::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
#[derive(Serialize, Deserialize)] struct Film { title: String }
#[derive(Serialize, Deserialize)] struct Item { title: String, done: bool }
#[derive(Serialize, Deserialize)] struct Invoice { r#type: String }
#[derive(Serialize, Deserialize)] struct Site { title: String }
fn user_confirmed(device: &str, code: &str) -> bool { true }
fn show(code: &str) {}
fn print_page(code: &str) {}
fn show_edit_button() {}
fn show_no_access() {}
fn show_progress(fraction: f64) {}
fn show_rows(rows: Vec<ViewRow>) {}
fn show_items(rows: Vec<Doc<Item>>) {}
fn draw(rows: &[Doc<Item>]) {}
fn show_list(rows: Vec<Doc<Item>>) {}
fn words_of_pdf(bytes: &[u8]) -> Result<String> { todo!() }
fn save(id: &str, film: Film) {}
fn remove(id: &str) {}
fn save_key(key: &str) {}
fn editor(text: &str) -> String { todo!() }
fn next_piece() -> Option<Vec<u8>> { None }
struct Given {
    directory: PathBuf, north_directory: PathBuf, south_directory: PathBuf, password: String, saved_key: Option<String>, old: String, another: String, link: String,
    identity_file: String, identity_password: String, id: String, trip: String, points: String, request: String,
    text_of_ben: String, password_of_ben: String, text_of_cleo: String, password_of_cleo: String, pin: String, printed_code: String, sheet_text: String, sheet_password: String, last_day: mindoodb::Timestamp,
    anna: Tenant, ben: Tenant, team: Tenant, phone: Tenant, tablet: Tenant, administration: Administration, change: Change, note: Doc<Item>, range: Range<u64>,
    notes: Database, films: Database, db: Database, people: Database, trips: Database, list: Database, yesterday: Database,
    by_country: Value, row: ViewRow, nav: ViewNavigator, numbers: Vec<f32>, question: Vec<f32>, answer: std::fs::File,
}
'''
FIELDS = re.findall(r'(\w+): ', HEAD[HEAD.index('struct Given'):])


def compile(code, AT):
    out = [HEAD]
    for n, c in enumerate(code):
        # Only what it uses, for a name may stand for something else in the next one.
        used = [f for f in FIELDS if re.search(rf'\b{f}\b', c)]
        out.append(f'async fn s{n}(Given {{ {", ".join(used)}{", " if used else ""}.. }}: Given) -> Result<(), Box<dyn std::error::Error>> {{\n{c}\nOk(())\n}}\n')
    (AT / 'src').mkdir(parents=True, exist_ok=True)
    (AT / 'src/lib.rs').write_text('\n'.join(out))
    (AT / 'Cargo.toml').write_text(f'''[package]
name = "guide"
edition = "2021"
[dependencies]
mindoodb = {{ path = "{ROOT}/crates/sdk" }}
serde = {{ version = "1", features = ["derive"] }}
tokio = {{ version = "1", features = ["rt", "sync"] }}
[workspace]
''')
    # The versions of this repository, and what it has built already.
    (AT / 'Cargo.lock').write_text((ROOT / 'Cargo.lock').read_text())
    return subprocess.run(['cargo', 'check', '-q', '--offline'], cwd=AT, stdin=subprocess.DEVNULL, capture_output=True, text=True, env=os.environ | {'CARGO_TARGET_DIR': str(ROOT / 'target')})


def main():
    code = re.findall(r'^```rust\n(.*?)^```$', guide('rust', (ROOT / 'docs/guide.md').read_text()), re.S | re.M)
    assert len(code) > 55, len(code)
    done = compile(code, AT)
    print(done.stderr, end='')
    print(f'{len(code)} snippets', 'compile' if done.returncode == 0 else 'do NOT compile')
    return done.returncode


if __name__ == '__main__':
    sys.exit(main())
