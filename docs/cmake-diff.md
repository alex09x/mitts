# Comparing CMake and Wefti

The two checks answer different questions. The syntax check compares whether
the parsers accept a file. The project check runs both generators, then asks
the same Ninja executable what it would build.

## Environment

Use a Linux Docker host, Python 3.10 or newer and Git. Set `CMAKE_ROOT_DIR`
and `WEFTI_ROOT_DIR` to the extracted release directories containing
`bin/cmake`. Use [CMake 4.5.1](https://github.com/Kitware/CMake/releases/tag/v4.5.1)
and [Wefti 0.4.3](https://github.com/wefti/wefti/releases/tag/v0.4.3).
Wefti selects compatibility mode by executable name. The image build and the
archive collector need network access. The project runs have no network, no
checkout mounts and no credentials. Use a dedicated test host.

```sh
docker build -t mitts-cmake-diff:043 - < scripts/cmake_diff.Dockerfile
python3 -B scripts/test_cmake_diff.py
```

## Project checks

Set `SOURCES` to a directory with one local Git checkout per project, named
as in [the corpus](../scripts/cmake_corpus.json). The runner exports the
specified tag with `git archive`. Local edits and untracked files stay out.
For spdlog, provide a tar archive of the Catch2 revision its tests request.

```sh
git -C "$SOURCES/Catch2" archive 53d0d913a422d356b23dd927547febdf69ee9081 > catch2.tar
python3 scripts/cmake_diff.py --cmake "$CMAKE_ROOT_DIR" --wefti "$WEFTI_ROOT_DIR" \
  --sources "$SOURCES" --catch2 catch2.tar --out /tmp/cmake-results
```

Use `--project tinyxml2` for one project. Repeat the flag to select several.
Choose a new report directory each time. For other repositories, pass a
manifest with the same schema via `--manifest`.

Each side gets a fresh container with identical tool and source paths.
The runner sets Release mode, a CMake policy minimum of 3.5 for older
projects, and disconnected FetchContent. It checks a dry run, uses
`ninja -t compdb -x` for expanded commands and `ninja -t query` for inputs.
It compares compile, archive and link rules plus the prerequisites of
`all`. Known rule names map to common categories. Argument and input order
remain significant. The default command lists are compared as multisets.

`summary.jsonl` records commits, stages, edge counts and differences.
Each project directory contains both snapshots. Exit code 0 means all
comparisons matched, 1 means a difference, 2 means at least one side failed.
A difference needs investigation. A path alias can change an edge without
changing a command. Matching graphs do not prove binary equivalence or
cover every Ninja attribute, installation rule or test.

## Syntax checks

Use a fresh corpus directory. The collector saves original nonempty
`CMakeLists.txt` files up to 1 MiB by digest, with their repositories, commits
and paths. Keep the corpus outside the checkout.

```sh
python3 scripts/cmake_diff_collect.py /tmp/cmake-inputs
docker run --rm --network none --read-only --user 65534:65534 \
  --cap-drop ALL --security-opt no-new-privileges --pids-limit 64 --memory 768m \
  --tmpfs /tmp:rw,noexec,nosuid,size=32m -e HOME=/tmp \
  -v "$CMAKE_ROOT_DIR:/opt/reference:ro" -v "$WEFTI_ROOT_DIR:/opt/candidate:ro" \
  -v /tmp/cmake-inputs:/corpus:ro -v "$PWD/scripts/cmake_diff_syntax.py:/syntax.py:ro" \
  mitts-cmake-diff:043 python3 -I /syntax.py > syntax.jsonl
```

Only a temporary script copy gets a leading `return()`. The harness checks
that both tools still reject an unterminated command and skip a subsequent
fatal message. This tests parsing in script mode. It does not exercise
variable expansion, conditional branches or dependency resolution.
The report lists rejected inputs, disagreements and execution errors by
digest. Its last line counts unique inputs and original paths.
