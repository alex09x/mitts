# Mitts Build — S3 storage contract checks
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Run against a disposable bucket with separate writer and reader profiles.

Requires boto3 for this probe only. The writer must have GetObject and PutObject
under pilot/ only. The reader needs GetObject there. Neither needs DeleteObject.
Set expiration on pilot/ before running. Each run leaves one small object.
"""

import argparse
import hashlib
import secrets
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier

import boto3
from botocore.config import Config
from botocore.exceptions import ClientError


def status(operation, **kwargs):
    try:
        result = operation(**kwargs)
    except ClientError as error:
        result = error.response
    return result["ResponseMetadata"]["HTTPStatusCode"]


def check(bucket, writer, second, reader):
    nonce = secrets.token_hex(16)
    key = f"pilot/{nonce}/fixture"
    args = {"Bucket": bucket, "Key": key}
    data = [secrets.token_bytes(4096) for _ in range(2)]
    ready = Barrier(2, timeout=15)

    def upload(index):
        ready.wait()
        return status(
            (writer, second)[index].put_object,
            **args,
            Body=data[index],
            IfNoneMatch="*",
        )

    with ThreadPoolExecutor(max_workers=2) as pool:
        codes = list(pool.map(upload, range(2)))
    print("Concurrent conditional PUT", codes)
    if sorted(codes) not in ([200, 412], [200, 409]):
        raise RuntimeError("Expected one successful writer and one conflict")
    expected = data[codes.index(200)]
    retry = status(writer.put_object, **args, Body=b"replacement", IfNoneMatch="*")
    if retry != 412:
        raise RuntimeError(f"Existing object must reject replacement, got {retry}")
    with reader.get_object(**args)["Body"] as stream:
        actual = stream.read(len(expected) + 1)
    if (
        actual != expected
        or hashlib.sha256(actual).digest() != hashlib.sha256(expected).digest()
    ):
        raise RuntimeError("Reader did not receive the winning payload")
    print("GET bytes and SHA-256 match")
    for label, client, path in (
        ("reader", reader, key + "-denied"),
        ("writer outside prefix", writer, f"denied/{nonce}"),
    ):
        code = status(client.put_object, Bucket=bucket, Key=path, Body=b"denied")
        if code != 403:
            raise RuntimeError(f"Expected 403 for {label}, got {code}")
        print(label, code)
    # Use a fresh key, so a misconfigured writer cannot delete the winning fixture.
    code = status(writer.delete_object, Bucket=bucket, Key=key + "-delete-denied")
    if code != 403:
        raise RuntimeError(f"Expected 403 for writer DELETE, got {code}")
    print("writer DELETE", code)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bucket", required=True)
    parser.add_argument("--endpoint")
    parser.add_argument("--region", required=True)
    parser.add_argument("--writer", required=True)
    parser.add_argument("--reader", required=True)
    args = parser.parse_args()

    def client(profile):
        return boto3.Session(profile_name=profile).client(
            "s3",
            endpoint_url=args.endpoint,
            region_name=args.region,
            config=Config(
                signature_version="s3v4",
                connect_timeout=5,
                read_timeout=10,
                retries={"total_max_attempts": 1},
                s3={"addressing_style": "path" if args.endpoint else "auto"},
            ),
        )

    check(args.bucket, client(args.writer), client(args.writer), client(args.reader))


if __name__ == "__main__":
    main()
