// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The same sources build the same module from other folders and with CRLF
//! line endings. See `rk_fuzz::reproducible`.
#![no_main]
use libfuzzer_sys::{Corpus, fuzz_target};

fuzz_target!(|case: &[u8]| -> Corpus {
    let Some(source) = rk_fuzz::as_source(case) else {
        return Corpus::Reject;
    };
    if let Err(finding) = rk_fuzz::reproducible::check(source) {
        panic!("{finding}");
    }
    Corpus::Keep
});
