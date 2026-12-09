//! Корневые сертификаты для HTTPS.
//!
//! В emOS нет `/etc/ssl/certs`, а reqwest (rustls-platform-verifier) на Linux
//! берёт корни из системы или из `SSL_CERT_FILE`. Без них HTTP-клиенты не
//! собираются, и dotvoice не стартует. Поэтому, если корней в системе нет,
//! пишем встроенный набор Mozilla (`webpki-root-certs`) в PEM и указываем на
//! него `SSL_CERT_FILE`. Заданный и существующий `SSL_CERT_FILE` не трогаем.

use base64::Engine as _;
use std::path::{Path, PathBuf};

/// Где обычно лежат корни в Linux-дистрибутивах.
const SYSTEM_BUNDLES: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
    "/etc/pki/tls/cacert.pem",
];

/// Встроенные корни Mozilla в PEM.
pub fn pem() -> String {
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut out = String::new();
    for cert in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        out.push_str("-----BEGIN CERTIFICATE-----\n");
        let enc = b64.encode(cert.as_ref());
        for line in enc.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).unwrap_or_default());
            out.push('\n');
        }
        out.push_str("-----END CERTIFICATE-----\n");
    }
    out
}

fn usable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.len() > 0)
}

/// Нужен ли встроенный набор: ни `SSL_CERT_FILE`/`SSL_CERT_DIR`, ни системных корней.
fn needs_bundle() -> bool {
    if !cfg!(target_os = "linux") {
        return false; // macOS и прочие: корни даёт сама система
    }
    if std::env::var_os("SSL_CERT_FILE").is_some_and(|p| usable(Path::new(&p))) {
        return false;
    }
    if std::env::var_os("SSL_CERT_DIR").is_some() {
        return false;
    }
    !SYSTEM_BUNDLES.iter().any(|p| usable(Path::new(p)))
}

/// Записать встроенные корни в `dir` и выставить `SSL_CERT_FILE`, если в
/// системе корней нет. Возвращает путь, если набор пришлось подложить.
///
/// # Safety
/// Меняет окружение процесса: вызывать до запуска других потоков.
pub unsafe fn ensure_bundle(dir: &Path) -> Option<PathBuf> {
    if !needs_bundle() {
        return None;
    }
    let path = dir.join("dotvoice-ca.pem");
    let data = pem();
    if std::fs::read_to_string(&path).ok().as_deref() != Some(data.as_str()) {
        let tmp = path.with_extension("pem.new");
        std::fs::write(&tmp, &data).ok()?;
        std::fs::rename(&tmp, &path).ok()?;
    }
    // SAFETY: по контракту функции других потоков ещё нет.
    unsafe { std::env::set_var("SSL_CERT_FILE", &path) };
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pem_has_every_root_and_decodes() {
        let p = pem();
        let n = p.matches("-----BEGIN CERTIFICATE-----").count();
        assert_eq!(n, webpki_root_certs::TLS_SERVER_ROOT_CERTS.len());
        assert!(n > 100, "{n}");
        let first: String = p
            .lines()
            .skip(1)
            .take_while(|l| !l.starts_with("-----END"))
            .collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(first)
            .unwrap();
        assert_eq!(der, webpki_root_certs::TLS_SERVER_ROOT_CERTS[0].as_ref());
    }
}
