//! TLS setup: loads configured PEM files or generates a self-signed
//! certificate for local use.

use crate::config::Config;
use crate::paths;
use anyhow::{Context, Result};
use chrono::{Datelike, Duration, Utc};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_rustls::TlsAcceptor;

pub fn default_cert_paths() -> (PathBuf, PathBuf) {
    (paths::tls_dir().join("cert.pem"), paths::tls_dir().join("key.pem"))
}

pub fn cert_paths(cfg: &Config) -> (PathBuf, PathBuf) {
    if !cfg.tls.cert_file.trim().is_empty() && !cfg.tls.key_file.trim().is_empty() {
        (crate::config::expand_tilde(cfg.tls.cert_file.trim()), crate::config::expand_tilde(cfg.tls.key_file.trim()))
    } else {
        default_cert_paths()
    }
}

/// Generate a self-signed certificate valid for localhost, 127.0.0.1 and
/// this machine's host name (about two years, the limit Apple accepts).
pub fn generate_self_signed() -> Result<(PathBuf, PathBuf)> {
    let (cert_path, key_path) = default_cert_paths();
    std::fs::create_dir_all(paths::tls_dir())?;
    let host = crate::config::local_hostname();
    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string(), "::1".to_string()];
    if host != "localhost" {
        names.push(host.clone());
        if !host.ends_with(".local") {
            names.push(format!("{host}.local"));
        }
    }
    let mut params = rcgen::CertificateParams::new(names)?;
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "LocalIMAP");
    dn.push(rcgen::DnType::OrganizationName, "LocalIMAP (self-signed)");
    params.distinguished_name = dn;
    let start = Utc::now() - Duration::days(1);
    let end = Utc::now() + Duration::days(820);
    params.not_before = rcgen::date_time_ymd(start.year(), start.month() as u8, start.day() as u8);
    params.not_after = rcgen::date_time_ymd(end.year(), end.month() as u8, end.day() as u8);
    let key = rcgen::KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    std::fs::write(&cert_path, cert.pem())?;
    std::fs::write(&key_path, key.serialize_pem())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok((cert_path, key_path))
}

pub fn acceptor(cfg: &Config) -> Result<TlsAcceptor> {
    let (cert_path, key_path) = cert_paths(cfg);
    if !cert_path.exists() || !key_path.exists() {
        if cert_path == default_cert_paths().0 {
            generate_self_signed()?;
        } else {
            anyhow::bail!("TLS certificate {} or key {} not found", cert_path.display(), key_path.display());
        }
    }
    let certs = {
        let mut r = std::io::BufReader::new(
            std::fs::File::open(&cert_path).with_context(|| format!("opening {}", cert_path.display()))?,
        );
        rustls_pemfile::certs(&mut r).collect::<Result<Vec<_>, _>>()?
    };
    let key = {
        let mut r = std::io::BufReader::new(
            std::fs::File::open(&key_path).with_context(|| format!("opening {}", key_path.display()))?,
        );
        rustls_pemfile::private_key(&mut r)?.context("no private key found in key file")?
    };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}
