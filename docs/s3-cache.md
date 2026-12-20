# Share build results through S3

Mitts talks directly to one private bucket. Remote access is off by default. Only trusted builds should write to the bucket. A writer can supply both a file and its checksum. See [what can move between machines](s3-portability.md) before enabling the cache on a shared runner.

## Try a build

Set `MITTS_S3_PROFILE` to select a section in the AWS shared credentials file. The default path is `~/.aws/credentials`. Set `AWS_SHARED_CREDENTIALS_FILE` to an absolute path to override it. Mitts reads the file again for each remote action, so a separate credential manager can rotate temporary role credentials. It reads `aws_access_key_id`, `aws_secret_access_key` and the optional `aws_session_token`. It does not execute profile commands or assume roles from the AWS config file.

Without an explicit Mitts profile, environment credentials take precedence over `AWS_PROFILE` and then the default profile. Supply both `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, plus `AWS_SESSION_TOKEN` for temporary sessions. Keep credentials out of the repository. Only use a trusted build environment since build scripts can inherit environment variables. Region selection checks `MITTS_S3_REGION`, `AWS_REGION` and `AWS_DEFAULT_REGION` in that order.

```sh
export MITTS_S3_BUCKET=example-build-cache
export MITTS_S3_REGION=us-west-1
export MITTS_S3_PREFIX=pilot/team
export MITTS_S3_PROFILE=build-reader
export MITTS_S3_MODE=read-only
unset MITTS_S3_ENDPOINT
mitts build --locked
```

For Amazon S3, choose the region that holds your bucket. For SeaweedFS or another compatible endpoint, set its region and service URL. This example assumes a trusted CI job and a separate writer profile.

```sh
export MITTS_S3_ENDPOINT=https://objects.example.com
export MITTS_S3_REGION=us-east-1
export MITTS_S3_PROFILE=build-writer
export MITTS_S3_MODE=write-only
mitts build --locked
```

Omit `MITTS_S3_ENDPOINT` for the standard regional AWS endpoint. Custom endpoints use path-style addressing. Use HTTPS. Plain HTTP is accepted only on loopback for local tests. Set `MITTS_S3_CA_BUNDLE` to a PEM file to trust a private CA for this client only. The file replaces the client's usual roots.

Use `read-only` on a consumer and `write-only` on a producer, or `read-write` for both. The bucket policy controls access. Grant GetObject to readers and PutObject to writers on the chosen prefix. Normal builds need neither ListBucket nor DeleteObject. Use `off` to disable remote access while retaining the local cache.

## CMake projects

The experimental Linux [CMake adapter](cmake.md#share-the-cmake-cache-through-s3)
uses the same modes and credentials. A writer publishes every locally cached
CMake output, including final binaries and depfiles. Give write access only
to trusted builders. Use distinct prefixes for projects with different access
rules.

The CMake namespace is `<prefix>/v2/cmake-v1-<target>/<tool-fingerprint>/`.
Actions and CAS objects use the same three directory levels shown below.
Small files use their full content digest. Files over 8 MiB use ordered
8 MiB parts with individual digests and a digest for the reassembled file.
The writer publishes the action last. Expire both kinds of objects together.
The 64 MiB Rust limit does not apply to CMake outputs.

## Which Rust dependencies travel

Libraries from immutable registry and git sources travel, with their dependencies, build-script results and Rust flags in the key. An entry holds the rlib, its metadata and, with unpacked DWARF on Linux, its `.dwo` files. Workspace packages, binaries, proc macros and outputs that name a path of the writing machine stay local. Each file is limited to 64 MiB. For a cache miss, the client looks up an action under the configured prefix (default `mitts`).

Readers and writers can use different cache directories, including with unpacked DWARF: [what can move between machines](s3-portability.md#unpacked-dwarf) explains how the `.dwo` paths follow the reader's cache. The default macOS dev profile produces separate debug objects, and those builds stay local. For a portable test on macOS, set `CARGO_PROFILE_DEV_DEBUG=0` on both machines.

```text
<prefix>/v2/<target>/<compiler-version-hash>/actions/aa/bb/cc/<action-key-hash>
<prefix>/v2/<target>/<compiler-version-hash>/cas/aa/bb/cc/<sha256>
```

Each object uses the first six hex digits of its own hash in three pairs. For example, a blob whose SHA-256 starts with `0012ef` goes under `cas/00/12/ef/`. The filename keeps all 64 digits. Mitts computes the key directly without listing directories or creating empty prefixes.

Since 0.6 the [local shared cache](architecture.md#4-store-layout) uses the same partition and shard names. The S3 layout stays at v2. You can keep your bucket, prefix and existing v2 objects. Local action records and remote records use different formats. Let Mitts transfer them.

If an earlier client wrote under `<prefix>/v1/`, retire that prefix only after all clients have upgraded. A bucket administrator can expire it separately. The automatic cleanup of old local artifacts never contacts S3.

The writer uploads blobs before the action record and uses conditional PUT. The reader checks lengths and hashes before publishing a local action. A missing blob or an unavailable bucket causes local compilation. A corrupt existing object may require the bucket owner to remove it. Conditional writes cannot repair an existing object under the same key.

The owner sets expiration on the bucket. Start with a short lifetime for the disposable test prefix. Expiration is based on object age, not read frequency. An object referenced by a newer action can expire first. Check actual reclamation and old versions on your storage provider. Mitts does not set quotas or delete remote objects.

## Bucket policy and retention

Use a private bucket. The following example is an identity policy for trusted CI on one prefix. For a developer role, grant only `s3:GetObject`. Give untrusted jobs neither role. Review any other policies attached to those identities before relying on this restriction.

```json
{
  "Version": "2012-10-17",
  "Statement": [{
    "Effect": "Allow",
    "Action": ["s3:GetObject", "s3:PutObject"],
    "Resource": "arn:aws:s3:::example-build-cache/pilot/team/*"
  }]
}
```

Each target and compiler has its own namespace. This isolation can duplicate the same bytes under separate prefixes. Existing S3 Lifecycle rules match literal prefixes. For the example below, replace `COMPILER_HASH` with the actual directory name and repeat for other targets and compilers. Merge the rules with any existing bucket policy for expiration. Replacing the entire Lifecycle configuration can remove unrelated rules.

```json
{
  "Rules": [
    {
      "ID": "mitts-actions",
      "Filter": {"Prefix": "pilot/team/v2/x86_64-unknown-linux-gnu/COMPILER_HASH/actions/"},
      "Status": "Enabled",
      "Expiration": {"Days": 30}
    },
    {
      "ID": "mitts-blobs",
      "Filter": {"Prefix": "pilot/team/v2/x86_64-unknown-linux-gnu/COMPILER_HASH/cas/"},
      "Status": "Enabled",
      "Expiration": {"Days": 60}
    },
    {
      "ID": "mitts-incomplete",
      "Filter": {"Prefix": "pilot/team/"},
      "Status": "Enabled",
      "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 1}
    }
  ]
}
```

The client uses single PUT requests. The multipart rule is optional for buckets with other upload tools. On versioned buckets, configure noncurrent version expiration separately or old objects will continue using space. Check the provider's support for each rule. For a self-hosted endpoint, set a storage quota on its backing volume. The client has no remote garbage collector. A future collector would need to protect uploads in flight and objects referenced by other actions and preview deletions before applying them.

## Reproduce the two-host check

Use the same revision, Rust toolchain and compilation settings on two Linux x86-64 machines. Pick a fresh, shared prefix. Supply separate credentials for the two roles. Run this on the writer first, then on the reader with `MITTS_S3_TEST_ROLE=reader`. Use a fresh temporary test cache on each host.

```sh
MITTS_S3_TEST_ROLE=writer MITTS_CACHE_DIR="$(mktemp -d)" mitts test --locked --test s3_remote -- --ignored
```

The reader imports itoa, runs hello-rust and builds offline. It removes the imported blobs from the disposable local cache and checks that the next online build repairs the entry from S3. It also changes the profile and CPU flags to check that the original remote result is skipped. The default test role runs both stages on one machine.

In a remote-enabled build, Mitts remaps eligible dependency source directories to `/mitts/registry/<name>-<version>`. This affects debug paths and `file!()`. The remap is part of the action key. Keep the same mode and use `--offline` to reuse these entries without network access. Switching to `off` restores normal compiler paths and can cause a rebuild. A warm local hit makes no remote request, so enabling writes does not backfill a previously read-only cache.

Concurrent creators use `If-None-Match: *`. A 412 response means another writer already created the key. Mitts retries HTTP 409, 429 and 503 on GET and PUT twice. The owner must remove an existing corrupt object before a writer can replace it.

For a single-host test with two distinct identities set `MITTS_TEST_WRITER_PROFILE` and `MITTS_TEST_READER_PROFILE`. For an independent permissions check, run `python3 scripts/s3_contract.py --help` with boto3 installed. This probe uses its own `pilot/` prefix and named profiles.

## Troubleshooting

- **Nothing uploads.** Check for a warm local hit, `target-cpu=native` in the Rust flags, compiler wrappers or a coverage build. Set `MITTS_LOG_KEYS=1` on a trusted test build: it prints `[mitts::s3] imported <package>` for each import and `kept <package> local: <file> names <path>` for an output that names a path of the writer. Treat verbose logs as private.
- **A reader misses what a writer uploaded.** Both must use the same toolchain, target, profile, features and Rust flags in the same order. A different `.cargo/config.toml` or `RUSTFLAGS` changes every key.
- **HTTP 403.** Check the selected profile, its session token, bucket region and allowed prefix. A reader without listing rights can also receive 403 for a missing key. On SeaweedFS 4.57, a legacy Write grant allowed deletion in our test. Explicitly deny DeleteObject and DeleteObjectVersion and test the policy.
- **Slow or unavailable bucket.** Use `mitts build --locked --offline` with prefetched sources. To disable S3 persistently, set `MITTS_S3_MODE=off`. Keep the local store. If the bucket is lost, configure a new private bucket or prefix and populate it with a trusted build using an empty local store.
- **Disk growth.** Set `MITTS_CACHE_MAX_BYTES` for [local eviction](cache-limits.md). On the server, use quotas where available. Check expiration on a disposable prefix before relying on it. Verify delete markers and noncurrent versions separately. Mitts does not perform multipart uploads or remote garbage collection.

## When to use it

In [the measurements for #308](https://github.com/alex09x/mitts/issues/308), a warm local ripgrep build took 0.007 s. A fresh reader took 3.646 s against a nearby endpoint. Each remote hit needs an action lookup and one or more object downloads. On a high-latency connection, compiling a small dependency locally can finish sooner. Compare with S3 off on your runners before enabling it by default.

Independent units can transfer concurrently within the build's job limit. The client fetches only missing objects and caps each file at 64 MiB. It sends raw bytes and does not prefetch. The large synthetic transfer test used repetitive tables, so its compression ratio would give a misleading estimate for ordinary builds. Keep a persistent local store on long-lived runners.
