// Mitts Build — optional S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use anyhow::{anyhow, ensure, Result};
use rusty_s3::Credentials;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// Read once per eligible action so a credential provider can replace a
/// temporary session between actions. Never execute commands from a profile.
pub(super) fn load() -> Result<Credentials> {
    let selected = env::var_os("MITTS_S3_PROFILE");
    if selected.is_none()
        && [
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
        ]
        .iter()
        .any(|key| env::var_os(key).is_some())
    {
        return Credentials::from_env()
            .ok_or_else(|| anyhow!("incomplete S3 environment credentials"));
    }
    let profile = selected
        .or_else(|| env::var_os("AWS_PROFILE"))
        .unwrap_or_else(|| "default".into());
    let profile = profile
        .to_str()
        .ok_or_else(|| anyhow!("invalid profile name"))?;
    ensure!(
        !profile.is_empty() && !profile.contains(['[', ']', '\r', '\n']),
        "invalid profile name"
    );
    let file = if let Some(path) = env::var_os("AWS_SHARED_CREDENTIALS_FILE") {
        PathBuf::from(path)
    } else {
        std::env::home_dir()
            .ok_or_else(|| anyhow!("no home directory"))?
            .join(".aws/credentials")
    };
    ensure!(file.is_absolute(), "credentials path must be absolute");
    read(&file, profile)
}

fn read(file: &Path, profile: &str) -> Result<Credentials> {
    let contents =
        fs::read_to_string(file).map_err(|_| anyhow!("S3 credentials file unavailable"))?;
    let (mut key, mut secret, mut token) = (None, None, None);
    let mut active = false;
    let mut seen = false;
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') {
            active = line
                .strip_prefix('[')
                .and_then(|v| v.strip_suffix(']'))
                .map(str::trim)
                == Some(profile);
            ensure!(!active || !seen, "duplicate S3 profile");
            seen |= active;
            continue;
        }
        if !active || line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let slot = match name.trim().to_ascii_lowercase().as_str() {
            "aws_access_key_id" => &mut key,
            "aws_secret_access_key" => &mut secret,
            "aws_session_token" => &mut token,
            _ => continue,
        };
        ensure!(
            slot.is_none() && !value.trim().is_empty(),
            "invalid S3 credentials"
        );
        *slot = Some(value.trim());
    }
    let (Some(key), Some(secret)) = (key, secret) else {
        return Err(anyhow!("incomplete S3 profile"));
    };
    Ok(match token {
        Some(token) => Credentials::new_with_token(key, secret, token),
        None => Credentials::new(key, secret),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolated_profiles_and_rotated_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("credentials");
        for value in ["first==", "second=="] {
            fs::write(&path,format!("[default]\naws_access_key_id=wrong\n[reader]\naws_access_key_id=fixture\naws_secret_access_key=abc=\naws_session_token={value}\n[next]\naws_access_key_id=other\n")).unwrap();
            assert!(
                read(&path, "reader").unwrap()
                    == Credentials::new_with_token("fixture", "abc=", value)
            );
            assert!(read(&path, "default").is_err());
            assert!(read(&path, "missing").is_err());
        }
    }
    #[test]
    fn duplicate_or_incomplete_profile_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("credentials");
        fs::write(
            &path,
            "[a]\naws_access_key_id=one\n[a]\naws_secret_access_key=two\n",
        )
        .unwrap();
        assert!(read(&path, "a").is_err());
    }
}
