// Mitts Build — S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use anyhow::{anyhow, ensure, Result};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use std::{env, io::Read, time::Duration};
use url::Url;

pub(crate) struct Store {
    bucket: Bucket,
    credentials: Credentials,
    http: ureq::Agent,
    prefix: String,
}

fn valid(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

impl Store {
    pub fn configured(target: &str, compiler: &str, write: bool) -> Result<Option<Self>> {
        let mode = env::var("MITTS_S3_MODE").unwrap_or_default();
        match mode.as_str() {
            "" | "off" => return Ok(None),
            "read-only" if write => return Ok(None),
            "write-only" if !write => return Ok(None),
            "read-only" | "write-only" | "read-write" => (),
            _ => return Err(anyhow!("invalid S3 mode")),
        }
        let region = env::var("MITTS_S3_REGION").or_else(|_| env::var("AWS_REGION"))?;
        let bucket = env::var("MITTS_S3_BUCKET")?;
        let root = env::var("MITTS_S3_PREFIX").unwrap_or_else(|_| "mitts".into());
        ensure!(
            valid(&bucket) && valid(&region) && valid(target) && root.split('/').all(valid),
            "invalid S3 namespace"
        );
        let (endpoint, style) = match env::var("MITTS_S3_ENDPOINT") {
            Ok(s) => (Url::parse(&s)?, UrlStyle::Path),
            Err(env::VarError::NotPresent) => (
                Url::parse(&format!("https://s3.{region}.amazonaws.com"))?,
                UrlStyle::VirtualHost,
            ),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none()
                && endpoint.path() == "/"
                && (endpoint.scheme() == "https"
                    || (endpoint.scheme() == "http"
                        && matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]")))),
            "S3 needs HTTPS or loopback"
        );
        let credentials =
            Credentials::from_env().ok_or_else(|| anyhow!("missing AWS credentials"))?;
        Ok(Some(Self {
            bucket: Bucket::new(endpoint, style, bucket, region)?,
            credentials,
            http: ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(Duration::from_secs(10))
                .build(),
            prefix: format!("{root}/v1/{target}/{compiler}"),
        }))
    }

    pub fn get(&self, key: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let path = format!("{}/{key}", self.prefix);
        let signed = self
            .bucket
            .get_object(Some(&self.credentials), &path)
            .sign(Duration::from_secs(60));
        let response = match self.http.get(signed.as_str()).call() {
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(_) => return Err(anyhow!("S3 GET failed")),
            Ok(r) => r,
        };
        ensure!(response.status() == 200, "unexpected S3 response");
        let mut data = Vec::new();
        response
            .into_reader()
            .take(limit + 1)
            .read_to_end(&mut data)?;
        ensure!(data.len() as u64 <= limit, "oversize S3 object");
        Ok(Some(data))
    }

    pub fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        let path = format!("{}/{key}", self.prefix);
        let signed = self
            .bucket
            .put_object(Some(&self.credentials), &path)
            .sign(Duration::from_secs(60));
        match self
            .http
            .put(signed.as_str())
            .set("If-None-Match", "*")
            .send_bytes(bytes)
        {
            Ok(r) if r.status() == 200 => Ok(()),
            Err(ureq::Error::Status(412, _)) => Ok(()),
            _ => Err(anyhow!("S3 PUT failed")),
        }
    }
}
