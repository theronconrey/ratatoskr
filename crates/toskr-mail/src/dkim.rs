//! DKIM signing (RFC 6376): `rsa-sha256` with relaxed canonicalization of
//! headers and body.
//!
//! The signer is small and written here, on `ring`'s RSA, so that sending
//! mail does not bring a DNS resolver and a second TLS stack into the
//! server. The tests check its signatures with a separate implementation,
//! the `mail-auth` crate's verifier.

use std::fmt;

use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};

/// The header fields a signature covers, when the message has them. `From`
/// is required by the standard; the rest are what a reader sees and what
/// says the mail is automatic.
const SIGNED_HEADERS: [&str; 10] = [
    "From",
    "To",
    "Subject",
    "Date",
    "Message-ID",
    "MIME-Version",
    "Content-Type",
    "Content-Transfer-Encoding",
    "Auto-Submitted",
    "Reply-To",
];

/// The fields listed in a signature once more than they occur.
const OVERSIGNED: [&str; 4] = ["From", "To", "Subject", "Reply-To"];

/// Why a key could not be used, or a message could not be signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DkimError {
    /// The key file is not PEM with a private key in it.
    NotPem,
    /// The key is not an RSA private key this signer can use, and why.
    BadKey(String),
    /// The message has no `From` header, or no blank line after its
    /// headers.
    BadMessage(&'static str),
    /// Signing itself failed.
    Signing,
}

impl fmt::Display for DkimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPem => write!(
                f,
                "the DKIM key is not a PEM file holding a private key (BEGIN PRIVATE KEY or \
                 BEGIN RSA PRIVATE KEY)"
            ),
            Self::BadKey(reason) => write!(f, "the DKIM key cannot be used: {reason}"),
            Self::BadMessage(reason) => write!(f, "the message cannot be signed: {reason}"),
            Self::Signing => write!(f, "signing the message failed"),
        }
    }
}

impl std::error::Error for DkimError {}

/// An RSA key that signs mail for a domain under a selector.
pub struct DkimKey {
    key: RsaKeyPair,
    domain: String,
    selector: String,
}

impl fmt::Debug for DkimKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the key itself.
        f.debug_struct("DkimKey")
            .field("domain", &self.domain)
            .field("selector", &self.selector)
            .finish_non_exhaustive()
    }
}

impl DkimKey {
    /// Reads a key from PEM, in either form `openssl` writes: PKCS#8
    /// (`BEGIN PRIVATE KEY`) or PKCS#1 (`BEGIN RSA PRIVATE KEY`). It signs
    /// for `domain`, and its public half is published under `selector`.
    pub fn from_pem(pem: &str, domain: &str, selector: &str) -> Result<Self, DkimError> {
        // Both go into the signature's own tags, so only what a host name
        // is made of is taken.
        let label_ok = |name: &str| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        };
        if !label_ok(domain) || !label_ok(selector) || selector.contains('.') {
            return Err(DkimError::BadKey(
                "the domain and the selector must be plain names".to_owned(),
            ));
        }
        let (kind, der) = pem_private_key(pem).ok_or(DkimError::NotPem)?;
        let key = match kind {
            PemKind::Pkcs8 => RsaKeyPair::from_pkcs8(&der),
            PemKind::Pkcs1 => RsaKeyPair::from_der(&der),
        }
        .map_err(|err| DkimError::BadKey(err.to_string()))?;
        // (A key shorter than 2048 bits, which receivers do not trust, is
        // refused by the lines above: the library does not load one.)
        Ok(Self {
            key,
            domain: domain.to_ascii_lowercase(),
            selector: selector.to_ascii_lowercase(),
        })
    }

    /// The domain the key signs for.
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// The selector its public half is published under.
    pub fn selector(&self) -> &str {
        &self.selector
    }

    /// The name of the DNS TXT record that publishes the public half.
    pub fn dns_name(&self) -> String {
        format!("{}._domainkey.{}", self.selector, self.domain)
    }

    /// The value of that TXT record.
    pub fn dns_record(&self) -> String {
        format!(
            "v=DKIM1; k=rsa; p={}",
            base64_encode(&spki(self.key.public().as_ref()))
        )
    }

    /// Signs a message, given as it will go on the wire: headers, a blank
    /// line, body, with CRLF line ends. Returns the message with its
    /// `DKIM-Signature` header in front. `now` is the signing time, in
    /// seconds since 1970.
    pub fn sign(&self, message: &[u8], now: i64) -> Result<Vec<u8>, DkimError> {
        // A line end other than CRLF is not one to a verifier, which would
        // then hash other bytes than these.
        let lone = message.iter().enumerate().any(|(at, byte)| match byte {
            b'\n' => at == 0 || message[at - 1] != b'\r',
            b'\r' => message.get(at + 1) != Some(&b'\n'),
            _ => false,
        });
        if lone {
            return Err(DkimError::BadMessage("its lines do not all end CRLF"));
        }
        let (headers, body) = split_message(message).ok_or(DkimError::BadMessage(
            "there is no blank line after the headers",
        ))?;
        let fields = header_fields(headers);
        // Each name is listed once for each field of that name, taken from
        // the bottom up as the standard has it, and `From` once more than
        // it occurs, so that a second From added on the way breaks the
        // signature.
        let mut signed: Vec<(&str, Option<&[u8]>)> = Vec::new();
        for name in SIGNED_HEADERS {
            let mut found = fields
                .iter()
                .rev()
                .filter(|(field, _)| field.eq_ignore_ascii_case(name));
            let mut any = false;
            for (_, whole) in &mut found {
                signed.push((name, Some(*whole)));
                any = true;
            }
            if name == "From" && !any {
                return Err(DkimError::BadMessage("it has no From header"));
            }
            // The fields a reader acts on are listed once more than they
            // occur, so that another of the same name added on the way, a
            // second From or Subject or a Reply-To where there was none,
            // breaks the signature.
            if OVERSIGNED.contains(&name) {
                signed.push((name, None));
            }
        }
        let names: Vec<&str> = signed.iter().map(|(name, _)| *name).collect();
        let body_hash = base64_encode(
            ring::digest::digest(&ring::digest::SHA256, &relaxed_body(body)).as_ref(),
        );
        let unsigned = format!(
            "v=1; a=rsa-sha256; c=relaxed/relaxed; d={}; s={}; t={now};\r\n\th={};\r\n\tbh={body_hash};\r\n\tb=",
            self.domain,
            self.selector,
            names.join(":"),
        );
        // What is signed: each chosen header in its relaxed form, then the
        // signature header itself with an empty `b=` and no line end.
        let mut data = Vec::new();
        for (_, whole) in &signed {
            if let Some(whole) = whole {
                data.extend_from_slice(&relaxed_header(whole));
            }
        }
        let own = relaxed_header(format!("DKIM-Signature: {unsigned}").as_bytes());
        data.extend_from_slice(own.strip_suffix(b"\r\n").unwrap_or(&own));

        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                &data,
                &mut signature,
            )
            .map_err(|_| DkimError::Signing)?;
        // The signature is folded so that no line is longer than mail
        // allows.
        let encoded = base64_encode(&signature);
        let mut folded = String::new();
        for (at, chunk) in encoded.as_bytes().chunks(64).enumerate() {
            if at > 0 {
                folded.push_str("\r\n\t");
            }
            folded.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        }
        let mut out = format!("DKIM-Signature: {unsigned}{folded}\r\n").into_bytes();
        out.extend_from_slice(message);
        Ok(out)
    }
}

/// The header block and the body of a message: what is before and after
/// the first blank line. A message that is all headers has an empty body.
fn split_message(message: &[u8]) -> Option<(&[u8], &[u8])> {
    if let Some(at) = message.windows(4).position(|window| window == b"\r\n\r\n") {
        return Some((&message[..at + 2], &message[at + 4..]));
    }
    message
        .ends_with(b"\r\n")
        .then_some((message, &message[message.len()..]))
}

/// The header fields of a header block, each as its name and its whole
/// text with continuation lines, without the final line end.
fn header_fields(headers: &[u8]) -> Vec<(&str, &[u8])> {
    let mut fields: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    while start < headers.len() {
        let end = headers[start..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .map_or(headers.len(), |at| start + at);
        let continues = matches!(headers.get(start), Some(b' ' | b'\t'));
        match fields.last_mut() {
            Some(last) if continues => last.1 = end,
            _ => fields.push((start, end)),
        }
        start = end + 2;
    }
    fields
        .into_iter()
        .filter_map(|(start, end)| {
            let whole = &headers[start..end];
            let colon = whole.iter().position(|byte| *byte == b':')?;
            let name = std::str::from_utf8(&whole[..colon]).ok()?.trim_end();
            Some((name, whole))
        })
        .collect()
}

/// A header field in relaxed form: the name in lower case, the value
/// unfolded with each run of spaces and tabs made one space and none at
/// either end, then CRLF.
fn relaxed_header(whole: &[u8]) -> Vec<u8> {
    let colon = whole
        .iter()
        .position(|byte| *byte == b':')
        .unwrap_or(whole.len());
    let mut out: Vec<u8> = whole[..colon]
        .iter()
        .filter(|byte| !matches!(byte, b' ' | b'\t'))
        .map(u8::to_ascii_lowercase)
        .collect();
    out.push(b':');
    let mut pending_space = false;
    let mut started = false;
    for byte in whole.get(colon + 1..).unwrap_or_default() {
        match byte {
            b'\r' | b'\n' => {}
            b' ' | b'\t' => pending_space = started,
            other => {
                if pending_space {
                    out.push(b' ');
                }
                pending_space = false;
                started = true;
                out.push(*other);
            }
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// A body in relaxed form: spaces and tabs at the end of each line gone,
/// each other run of them one space, and no empty lines at the end. A body
/// that is then not empty ends with CRLF.
fn relaxed_body(body: &[u8]) -> Vec<u8> {
    let mut lines: Vec<Vec<u8>> = Vec::new();
    for line in body.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut out = Vec::with_capacity(line.len());
        let mut pending_space = false;
        for byte in line {
            if matches!(byte, b' ' | b'\t') {
                pending_space = true;
            } else {
                if pending_space {
                    out.push(b' ');
                }
                pending_space = false;
                out.push(*byte);
            }
        }
        lines.push(out);
    }
    while lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    let mut out = Vec::new();
    for line in lines {
        out.extend_from_slice(&line);
        out.extend_from_slice(b"\r\n");
    }
    out
}

enum PemKind {
    Pkcs8,
    Pkcs1,
}

/// The private key in a PEM file, as its kind and its DER bytes.
fn pem_private_key(pem: &str) -> Option<(PemKind, Vec<u8>)> {
    for (label, kind) in [
        ("PRIVATE KEY", PemKind::Pkcs8),
        ("RSA PRIVATE KEY", PemKind::Pkcs1),
    ] {
        let begin = format!("-----BEGIN {label}-----");
        let end = format!("-----END {label}-----");
        let Some(start) = pem.find(&begin) else {
            continue;
        };
        let rest = &pem[start + begin.len()..];
        let body = &rest[..rest.find(&end)?];
        return Some((kind, base64_decode(body)?));
    }
    None
}

/// An RSA public key in the form DKIM records carry: the PKCS#1 key that
/// `ring` gives, wrapped as a SubjectPublicKeyInfo.
fn spki(pkcs1: &[u8]) -> Vec<u8> {
    // rsaEncryption with NULL parameters.
    const ALGORITHM: [u8; 15] = [
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let mut bits = vec![0];
    bits.extend_from_slice(pkcs1);
    let mut inner = ALGORITHM.to_vec();
    inner.extend(der(0x03, &bits));
    der(0x30, &inner)
}

/// One DER element: its tag, its length, its content.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .into_iter()
            .skip_while(|byte| *byte == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64, padded.
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(group[0]) << 16 | u32::from(group[1]) << 8 | u32::from(group[2]);
        for (at, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if at <= chunk.len() {
                out.push(char::from(BASE64[(n >> shift) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decodes standard base64, ignoring white space. `None` if anything else
/// is in it or it is cut short.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0;
    let mut ended = false;
    for c in text.bytes() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == b'=' {
            ended = true;
            continue;
        }
        if ended {
            return None;
        }
        let value = BASE64.iter().position(|b| *b == c)? as u32;
        buffer = buffer << 6 | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    (bits < 6 && buffer == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_and_matches_known_values() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(plain.as_bytes()), encoded);
            assert_eq!(base64_decode(encoded).unwrap(), plain.as_bytes());
        }
        assert_eq!(base64_decode("Zm9v\nYmFy\r\n").unwrap(), b"foobar");
        assert_eq!(base64_decode("Zm9v!"), None);
        assert_eq!(base64_decode("Zg==Zg=="), None);
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decode(&base64_encode(&all)).unwrap(), all);
    }

    #[test]
    fn relaxed_forms_follow_the_standard() {
        // The examples of RFC 6376, section 3.4.5.
        assert_eq!(relaxed_header(b"A: X"), b"a:X\r\n");
        assert_eq!(relaxed_header(b"B : Y\t\r\n\tZ  "), b"b:Y Z\r\n");
        assert_eq!(relaxed_body(b" C \r\nD \t E\r\n\r\n\r\n"), b" C\r\nD E\r\n");
        assert_eq!(relaxed_body(b""), b"");
        assert_eq!(relaxed_body(b"\r\n\r\n"), b"");
        assert_eq!(relaxed_body(b"no line end"), b"no line end\r\n");
    }

    #[test]
    fn headers_are_split_with_their_continuation_lines() {
        let (headers, body) =
            split_message(b"From: a@b\r\nSubject: one\r\n two\r\nTo: c@d\r\n\r\nbody\r\n").unwrap();
        assert_eq!(body, b"body\r\n");
        let fields = header_fields(headers);
        let names: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["From", "Subject", "To"]);
        assert_eq!(fields[1].1, b"Subject: one\r\n two");
        assert!(split_message(b"no blank line").is_none());
        assert_eq!(split_message(b"From: a@b\r\n").unwrap().1, b"");
    }
}
