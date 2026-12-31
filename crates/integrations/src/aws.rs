//! Signature Version 4, which AWS and storage that works like S3 want on every request:
//! <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html>

use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use podnest_core::Secret;
use reqwest::Method;
use sha2::{Digest, Sha256};
use url::Url;

/// What AWS leaves as it is in an address.
const ENCODE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

/// Signs requests to one service with a person's keys.
///
/// Trim the keys before `Http::new` gets the settings, so that what it hides from errors is what is
/// sent.
pub(crate) struct Signer {
    pub(crate) access_key_id: Secret,
    pub(crate) secret_access_key: Secret,
    /// Only temporary keys have one.
    pub(crate) session_token: Option<Secret>,
    pub(crate) region: String,
    /// The service's name in signatures, such as `s3` or `route53`.
    pub(crate) service: &'static str,
}

impl Signer {
    /// Returns all headers to send: `headers`, whose names are in lowercase, and those that make up
    /// the signature. Set the query of `url` with `set_query`, and send exactly this address and
    /// body.
    pub(crate) fn sign(
        &self,
        method: &Method,
        url: &Url,
        headers: &[(&'static str, &str)],
        body: &[u8],
        now: SystemTime,
    ) -> Vec<(&'static str, String)> {
        let time = timestamp(now);
        let day = &time[..8];
        let checksum = sha256(body);
        let mut send: Vec<_> = headers.iter().map(|(name, v)| (*name, (*v).to_owned())).collect();
        send.push(("x-amz-date", time.clone()));
        if let Some(token) = &self.session_token {
            send.push(("x-amz-security-token", token.expose().to_owned()));
        }
        // S3 wants it as a header too, and the others do not.
        if self.service == "s3" {
            send.push(("x-amz-content-sha256", checksum.clone()));
        }
        let path = signed_path(url, self.service);

        let mut signed = send.clone();
        signed.push(("host", host(url)));
        signed.sort();
        let names = signed.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(";");
        let lines: String =
            signed.iter().map(|(name, value)| format!("{name}:{}\n", value.trim())).collect();
        let query = url.query().unwrap_or_default();
        let request = format!("{method}\n{path}\n{query}\n{lines}\n{names}\n{checksum}");

        let scope = format!("{day}/{}/{}/aws4_request", self.region, self.service);
        let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", sha256(request.as_bytes()));
        let start = format!("AWS4{}", self.secret_access_key.expose()).into_bytes();
        let key = [day, &self.region, self.service, "aws4_request"]
            .into_iter()
            .fold(start, |key, part| hmac(&key, part));
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={}",
            self.access_key_id.expose(),
            hex::encode(hmac(&key, &text))
        );
        send.push(("authorization", authorization));
        send
    }
}

/// The path as the signature wants it. `Url` leaves characters such as `=` as they are, but AWS
/// signs them encoded. S3 keeps what is already encoded, and the others encode that once more.
fn signed_path(url: &Url, service: &str) -> String {
    const PATH: &AsciiSet = &ENCODE.remove(b'/');
    const S3_PATH: &AsciiSet = &PATH.remove(b'%');
    utf8_percent_encode(url.path(), if service == "s3" { S3_PATH } else { PATH }).to_string()
}

/// Sets the query, sorted and encoded as the signature wants it.
pub(crate) fn set_query(url: &mut Url, query: &[(&str, &str)]) {
    let encode = |text| utf8_percent_encode(text, ENCODE).to_string();
    let mut parts: Vec<_> = query.iter().map(|(name, v)| (encode(name), encode(v))).collect();
    parts.sort();
    let parts: Vec<_> = parts.iter().map(|(name, value)| format!("{name}={value}")).collect();
    url.set_query((!parts.is_empty()).then(|| parts.join("&")).as_deref());
}

fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    url.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"))
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn hmac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// The time in UTC as AWS writes it, such as `20261231T123456Z`.
fn timestamp(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 1 March of the year 0, so that a leap day is the last day of its year. From
    // Howard Hinnant, <https://howardhinnant.github.io/date_algorithms.html#civil_from_days>.
    let days = days + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn signer(id: &str, secret: &str, service: &'static str) -> Signer {
        Signer {
            access_key_id: id.into(),
            secret_access_key: secret.into(),
            session_token: None,
            region: "us-east-1".into(),
            service,
        }
    }

    fn authorization<'a>(headers: &'a [(&'static str, String)]) -> &'a str {
        &headers.iter().find(|(name, _)| *name == "authorization").unwrap().1
    }

    #[test]
    fn writes_the_time_as_aws_wants_it() {
        for (seconds, expected) in [
            (0, "19700101T000000Z"),
            (951_868_799, "20000229T235959Z"),
            (1_440_938_160, "20150830T123600Z"),
            (1_798_720_496, "20261231T123456Z"),
        ] {
            assert_eq!(timestamp(at(seconds)), expected);
        }
    }

    // "get-vanilla" in AWS's own test suite for the signature.
    #[test]
    fn signs_like_aws() {
        let signer = signer("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "service");
        let url = Url::parse("https://example.amazonaws.com/").unwrap();
        let headers = signer.sign(&Method::GET, &url, &[], b"", at(1_440_938_160));
        assert_eq!(
            authorization(&headers),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
             SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    // "GET Bucket (List Objects)" in Amazon's documentation of the signature for S3.
    #[test]
    fn signs_like_s3() {
        let signer =
            signer("AKIAIOSFODNN7EXAMPLE", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "s3");
        let mut url = Url::parse("https://examplebucket.s3.amazonaws.com/").unwrap();
        set_query(&mut url, &[("prefix", "J"), ("max-keys", "2")]);
        let headers = signer.sign(&Method::GET, &url, &[], b"", at(1_369_353_600));
        assert_eq!(
            authorization(&headers),
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;x-amz-content-sha256;x-amz-date, \
             Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
        );
        assert!(headers.contains(&("x-amz-content-sha256", sha256(b""))));
    }

    // "PUT Object" in the same documentation. Its key has a `$`, which `Url` does not encode.
    #[test]
    fn encodes_a_name_in_the_path_like_s3() {
        let signer =
            signer("AKIAIOSFODNN7EXAMPLE", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "s3");
        let url = Url::parse("https://examplebucket.s3.amazonaws.com/test$file.text").unwrap();
        let given = [
            ("date", "Fri, 24 May 2013 00:00:00 GMT"),
            ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
        ];
        let body = b"Welcome to Amazon S3.";
        let headers = signer.sign(&Method::PUT, &url, &given, body, at(1_369_353_600));
        assert!(authorization(&headers).ends_with(
            "Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"
        ));
    }

    #[test]
    fn only_s3_does_not_encode_a_path_twice() {
        let url = Url::parse("https://a.test/a=b/c%20d+(~é)").unwrap();
        assert_eq!(signed_path(&url, "s3"), "/a%3Db/c%20d%2B%28~%C3%A9%29");
        assert_eq!(signed_path(&url, "ssm"), "/a%3Db/c%2520d%2B%28~%25C3%25A9%29");
    }

    #[test]
    fn everything_that_is_sent_is_signed_in_order() {
        let mut signer = signer("id", "secret", "ssm");
        signer.session_token = Some("t0ken".into());
        let url = Url::parse("http://127.0.0.1:9000/").unwrap();
        let given = [("x-amz-target", "A.B"), ("content-type", "application/json")];
        let headers = signer.sign(&Method::POST, &url, &given, b"{}", at(0));
        assert!(authorization(&headers).contains(
            "SignedHeaders=content-type;host;x-amz-date;x-amz-security-token;x-amz-target,"
        ));
        assert!(headers.contains(&("x-amz-security-token", "t0ken".into())));
        assert!(headers.contains(&("x-amz-target", "A.B".into())));
        assert!(headers.iter().all(|(name, _)| *name != "host"), "the client sends it itself");
        assert_eq!(host(&url), "127.0.0.1:9000");
    }

    #[test]
    fn a_query_is_sorted_and_encoded() {
        let mut url = Url::parse("https://a.test/?old=1").unwrap();
        set_query(&mut url, &[("uploads", ""), ("key", "a b/c+*~é")]);
        assert_eq!(url.query(), Some("key=a%20b%2Fc%2B%2A~%C3%A9&uploads="));
        set_query(&mut url, &[]);
        assert_eq!(url.as_str(), "https://a.test/");
    }
}
