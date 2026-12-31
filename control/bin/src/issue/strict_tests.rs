//! A certificate the cluster's own CA signs names the key that signed it,
//! as RFC 5280 wants of every certificate a CA signs: a client that checks
//! strictly (OpenSSL's x509_strict, as Python 3.13's default context asks)
//! takes it, and the CA the installer makes is one such a client takes.

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use x509_parser::extensions::ParsedExtension;
use x509_parser::pem::parse_x509_pem;

use super::*;

/// A CA made as the installer makes its default one
/// (installer/src/state.rs `generate_default_ca`).
fn the_installer_s_ca() -> Ca {
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Virtax Cluster CA");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let key = KeyPair::generate().expect("a key");
    let certificate = params.self_signed(&key).expect("signed");
    toml::from_str(&format!(
        "name = \"own\"\ncertificate = '''\n{}'''\nkey = '''\n{}'''\n",
        certificate.pem(),
        key.serialize_pem()
    ))
    .expect("the CA reads")
}

/// The key identifiers a PEM certificate names: its subject's, and its
/// authority's.
fn identifiers(pem: &str) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let (_, pem) = parse_x509_pem(pem.as_bytes()).expect("a PEM");
    let certificate = pem.parse_x509().expect("a certificate");
    let (mut subject, mut authority) = (None, None);
    for extension in certificate.extensions() {
        match extension.parsed_extension() {
            ParsedExtension::SubjectKeyIdentifier(id) => subject = Some(id.0.to_vec()),
            ParsedExtension::AuthorityKeyIdentifier(id) => {
                authority = id.key_identifier.as_ref().map(|id| id.0.to_vec());
            }
            _ => {}
        }
    }
    (subject, authority)
}

#[test]
fn a_certificate_the_cluster_s_ca_signs_names_its_key_and_a_strict_client_takes_it() {
    let ca = the_installer_s_ca();
    let (chain, _, _) = issued(&ca, &[String::from("host.example")]).expect("issued");
    let leaf_end = chain.find("-----END CERTIFICATE-----").expect("a leaf") + 25;
    let leaf = &chain[..leaf_end];
    let (ca_subject, _) = identifiers(ca.certificate.as_str());
    let (_, named) = identifiers(leaf);
    assert!(ca_subject.is_some(), "the CA names its own key");
    assert_eq!(
        named, ca_subject,
        "the certificate names the key that signed it"
    );
    let Ok(version) = std::process::Command::new("openssl")
        .arg("version")
        .output()
    else {
        eprintln!("no openssl here: the strict check is not run");
        return;
    };
    assert!(version.status.success());
    let directory = tempfile::tempdir().expect("a directory");
    let (ca_file, leaf_file) = (
        directory.path().join("ca.pem"),
        directory.path().join("leaf.pem"),
    );
    std::fs::write(&ca_file, ca.certificate.as_str()).expect("written");
    std::fs::write(&leaf_file, leaf).expect("written");
    let verified = std::process::Command::new("openssl")
        .args(["verify", "-x509_strict", "-CAfile"])
        .arg(&ca_file)
        .arg(&leaf_file)
        .output()
        .expect("openssl runs");
    assert!(
        verified.status.success(),
        "openssl verify -x509_strict: {}{}",
        String::from_utf8_lossy(&verified.stdout),
        String::from_utf8_lossy(&verified.stderr)
    );
}
