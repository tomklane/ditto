//! Signatures on updates. The private key belongs to the owner of the repository and is never in
//! this code. Once its public half is in `packaging/update-key.txt`, DITTO refuses any update that
//! wasn't signed with it.

use crate::disk::{hex, unhex};
use anyhow::{bail, Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

/// The public key this build trusts, or empty while none has been made.
pub const TRUSTED: &str = include_str!("../packaging/update-key.txt");

/// What gets signed. It names the version, so an older signed build can't be passed off as new.
fn message(version: &str, asset: &str, sha256: &str) -> Vec<u8> {
    format!("ditto update\n{version}\n{asset}\n{sha256}\n").into_bytes()
}

/// Makes a new pair: (private, public).
pub fn new_pair() -> (String, String) {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the system has no random numbers");
    let k = SigningKey::from_bytes(&b);
    (hex(&b), hex(k.verifying_key().as_bytes()))
}

pub fn public_of(private: &str) -> Result<String> {
    Ok(hex(key(private)?.verifying_key().as_bytes()))
}

fn key(private: &str) -> Result<SigningKey> {
    let b: [u8; 32] = unhex(private.trim())
        .and_then(|b| b.try_into().ok())
        .context("That isn't a DITTO signing key")?;
    Ok(SigningKey::from_bytes(&b))
}

pub fn sign(private: &str, version: &str, asset: &str, sha256: &str) -> Result<String> {
    Ok(hex(&key(private)?
        .sign(&message(version, asset, sha256))
        .to_bytes()))
}

/// Fails unless `sig` was made for exactly this file and version.
pub fn verify(
    public: &str,
    version: &str,
    asset: &str,
    sha256: &str,
    sig: Option<&str>,
) -> Result<()> {
    let public = public.trim();
    if public.is_empty() {
        return Ok(());
    }
    let Some(sig) = sig else {
        bail!("This update isn't signed, so it wasn't installed");
    };
    let k: [u8; 32] = unhex(public)
        .and_then(|b| b.try_into().ok())
        .context("This build's update key is damaged")?;
    let s: Option<[u8; 64]> = unhex(sig.trim()).and_then(|b| b.try_into().ok());
    let ok = s.is_some_and(|s| {
        VerifyingKey::from_bytes(&k).is_ok_and(|k| {
            k.verify(&message(version, asset, sha256), &Signature::from_bytes(&s))
                .is_ok()
        })
    });
    if !ok {
        bail!("This update's signature is wrong, so it wasn't installed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_key_file_and_version_pass() {
        let (private, public) = new_pair();
        assert_eq!(public_of(&private).unwrap(), public);
        let s = sign(&private, "0.3.0", "DITTO-Mac.zip", "abc").unwrap();
        verify(&public, "0.3.0", "DITTO-Mac.zip", "abc", Some(&s)).unwrap();
        let bad = |v: &str, a: &str, h: &str, s: Option<&str>, k: &str| {
            assert!(verify(k, v, a, h, s).is_err())
        };
        bad("0.2.0", "DITTO-Mac.zip", "abc", Some(&s), &public);
        bad("0.3.0", "DITTO-Windows.zip", "abc", Some(&s), &public);
        bad("0.3.0", "DITTO-Mac.zip", "abd", Some(&s), &public);
        bad("0.3.0", "DITTO-Mac.zip", "abc", None, &public);
        bad("0.3.0", "DITTO-Mac.zip", "abc", Some("zz"), &public);
        bad("0.3.0", "DITTO-Mac.zip", "abc", Some(&s), &new_pair().1);
        bad("0.3.0", "DITTO-Mac.zip", "abc", Some(&s), "damaged");
        // Until a key is set, updates are only checked by checksum.
        verify("", "0.3.0", "DITTO-Mac.zip", "abc", None).unwrap();
    }

    #[test]
    fn the_key_in_the_code_is_usable() {
        assert!(TRUSTED.trim().is_empty() || unhex(TRUSTED.trim()).is_some_and(|b| b.len() == 32));
    }
}
