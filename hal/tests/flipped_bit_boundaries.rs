// SPDX-License-Identifier: GPL-2.0-or-later

//! The package verifier refuses corruption at the boundaries of every authenticated section.

use oos_hal::update::{card::Backend, ed25519, hash, pkg};

#[test]
fn flipped_bit_boundaries() {
    // Derive a disposable test key, independent of the keys a scope trusts.
    let seed = hash::sha256(b"update boundary test");
    let keys = [ed25519::public_key(&seed)];
    let image = b"synthetic recovery image";
    let package = pkg::build(&seed, "20260101-000000", "test", image).unwrap();
    let (header, data) = pkg::verify(&package, &keys, Backend::StockRecovery).unwrap();
    assert_eq!(data, image);

    let signed_end = header.manifest.signed_text().len();
    let signature_start = signed_end + b"sig ".len();
    let signature_end = header.data_offset - b"\n\n".len();

    for (offset, expected) in [
        (0, "first line is not"),
        (signed_end - 1, "header has no signature line"),
        (header.data_offset - 1, "no header end"),
        (header.data_offset, "IMAGE SHA-256 MISMATCH"),
        (package.len() - 1, "IMAGE SHA-256 MISMATCH"),
    ] {
        let mut damaged = package.clone();
        damaged[offset] ^= 1;
        let error = pkg::verify(&damaged, &keys, Backend::StockRecovery).unwrap_err();
        assert!(error.contains(expected), "byte {offset}: {error}");
    }

    // The signature is stored as hex. Flip a bit in the decoded signature, not
    // in its text encoding, so both cases exercise the cryptographic check.
    let signature = hash::unhex(std::str::from_utf8(&package[signature_start..signature_end]).unwrap()).unwrap();
    assert_eq!(signature.len(), 64);
    for offset in [0, signature.len() - 1] {
        let mut corrupted_signature = signature.clone();
        corrupted_signature[offset] ^= 1;
        let mut damaged = package.clone();
        damaged[signature_start..signature_end].copy_from_slice(hash::hex(&corrupted_signature).as_bytes());
        let error = pkg::verify(&damaged, &keys, Backend::StockRecovery).unwrap_err();
        assert!(error.contains("SIGNATURE INVALID"), "signature byte {offset}: {error}");
    }
}
