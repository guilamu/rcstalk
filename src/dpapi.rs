//! Chiffrement par Windows (DPAPI) : seul ce compte Windows, sur ce PC, peut déchiffrer.

use std::ptr;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

fn take(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY : blob rempli par Windows, libéré par LocalFree après copie.
    if blob.pbData.is_null() {
        return Vec::new();
    }
    unsafe {
        let v = if blob.cbData == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec()
        };
        LocalFree(blob.pbData.cast());
        v
    }
}

pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY : pointeurs valides le temps de l'appel.
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    (ok != 0).then(|| take(out))
}

#[cfg(test)]
mod tests {
    #[test]
    fn aller_retour() {
        let clair = b"{\"essai\":\"session\"}";
        let chiffre = super::protect(clair).expect("chiffrement");
        assert_ne!(chiffre.as_slice(), clair.as_slice());
        assert_eq!(super::unprotect(&chiffre).expect("déchiffrement"), clair);
        assert!(super::unprotect(b"pas chiffre").is_none());
    }
}

pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY : pointeurs valides le temps de l'appel.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    (ok != 0).then(|| take(out))
}
