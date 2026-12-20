# Mitts Build — isolated CMake comparison environment.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ninja-build python3 pkg-config ca-certificates zlib1g-dev libssl-dev \
    && rm -rf /var/lib/apt/lists/*
