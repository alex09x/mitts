/*
 * Mitts Link — CodeView type-server diagnostics
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) fn unsupported(body: &[u8]) -> Result<String> {
    let path = body
        .get(20..)
        .ok_or("truncated CodeView type-server record")?;
    let end = path
        .iter()
        .position(|&byte| byte == 0)
        .ok_or("unterminated CodeView type-server path")?;
    let path =
        std::str::from_utf8(&path[..end]).map_err(|_| "non-UTF-8 CodeView type-server path")?;
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .ok_or("empty CodeView type-server name")?;
    let available = std::path::Path::new(path).is_file();
    let in_lib = std::env::var_os("LIB")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .any(|directory| directory.join(name).is_file());
    Ok(format!(
        "unsupported CodeView type server {name} (embedded path exists: {available}; LIB search found: {in_lib})"
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn reports_only_type_server_filename() {
        let mut body = vec![0; 20];
        body.extend_from_slice(b"Z:\\private\\unavailable.pdb\0");
        let message = super::unsupported(&body).unwrap();
        assert!(message.contains("unavailable.pdb"));
        assert!(!message.contains("private"));
        assert!(super::unsupported(&body[..20]).is_err());
    }
}
