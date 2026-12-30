//! Chiffrement de la session sous Linux, à la place de DPAPI (`dpapi.rs`) : AES-256-GCM, avec une
//! clé tirée au hasard et gardée dans `~/.config/RCSTalk/key`, que seul ce compte peut lire.
//!
//! C'est moins que DPAPI : qui copie tout le dossier copie aussi la clé.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;

type Key = [u8; 32];
const NONCE: usize = 12;

/// La clé enregistrée ; `create` : tirée au hasard s'il n'y en a pas encore.
fn key(path: &Path, create: bool) -> std::io::Result<Key> {
    let read = || -> std::io::Result<Key> {
        let bytes = std::fs::read(path)?;
        bytes.try_into().map_err(|_| std::io::ErrorKind::InvalidData.into())
    };
    match read() {
        Err(e) if create && matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData) => {}
        r => return r,
    }
    if let Some(dir) = path.parent() {
        crate::win::private_dir(dir)?;
    }
    let mut new = Key::default();
    rand::rngs::OsRng.fill_bytes(&mut new);
    // Écrite à côté puis renommée : un arrêt brutal ne laisse pas une clé à moitié écrite, avec
    // laquelle plus rien ne pourrait être enregistré.
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(&new)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(new)
}

fn saved_key(create: bool) -> Option<Key> {
    static KEY: Mutex<Option<Key>> = Mutex::new(None);
    let mut kept = KEY.lock().ok()?;
    if kept.is_none() {
        let path = dirs::config_dir()?.join("RCSTalk").join("key");
        *kept = key(&path, create)
            .inspect_err(|e| {
                if create || e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%e, "clé de chiffrement illisible");
                }
            })
            .ok();
    }
    *kept
}

/// Nonce, puis texte chiffré et son sceau.
fn seal(key: &Key, data: &[u8]) -> Option<Vec<u8>> {
    let mut nonce = [0u8; NONCE];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let sealed = Aes256Gcm::new(key.into()).encrypt(Nonce::from_slice(&nonce), data).ok()?;
    Some([&nonce[..], &sealed].concat())
}

fn open(key: &Key, data: &[u8]) -> Option<Vec<u8>> {
    let (nonce, sealed) = data.split_at_checked(NONCE)?;
    Aes256Gcm::new(key.into()).decrypt(Nonce::from_slice(nonce), sealed).ok()
}

pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    seal(&saved_key(true)?, data)
}

pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    open(&saved_key(false)?, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn aller_retour() {
        let (k, clair) = ([7; 32], b"{\"essai\":\"session\"}");
        let mut chiffre = seal(&k, clair).unwrap();
        assert_ne!(chiffre, seal(&k, clair).unwrap());
        assert_eq!(open(&k, &chiffre).unwrap(), clair);
        assert!(open(&[8; 32], &chiffre).is_none());
        *chiffre.last_mut().unwrap() ^= 1;
        assert!(open(&k, &chiffre).is_none());
        assert!(open(&k, b"court").is_none());
    }

    #[test]
    fn cle_enregistree() {
        let dir = std::env::temp_dir().join(format!("rcstalk-test-cle-{}", std::process::id()));
        let path = dir.join("key");
        assert!(key(&path, false).is_err());
        let k = key(&path, true).unwrap();
        assert_eq!(key(&path, false).unwrap(), k);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        // Clé abîmée : refaite seulement au moment d'enregistrer.
        std::fs::write(&path, "x").unwrap();
        assert!(key(&path, false).is_err());
        assert_ne!(key(&path, true).unwrap(), k);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
