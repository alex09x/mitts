# Security policy

## Supported versions

Fixes go into the latest release. Older releases are not patched: update with the
installer or `mitts` from crates.io.

## Reporting a vulnerability

Please don't open a public issue. Report it privately in one of two ways:

- [GitHub private vulnerability report](https://github.com/alex09x/mitts/security/advisories/new);
- email to <alex@prod.codes>.

Include the output of `mitts --version`, your OS, the steps or a small project that shows
the problem, and what an attacker gains from it.

The report stays private until a fixed release is out. The advisory credits you unless you
ask it not to.

## What counts

Reports about these are especially useful:

- a cached artifact restored for inputs it was not built from, or a way for one project
  to plant an artifact that another project then uses;
- a store object, local or in an S3 cache, that is accepted after it was changed;
- a dependency accepted with the wrong checksum;
- registry tokens or S3 credentials written to logs, cache keys or the store;
- the installers or the GitHub Action accepting a release archive that does not match its
  published SHA-256 sum.

Building a project runs its build scripts and proc macros with your permissions, as with
Cargo. That is not a vulnerability in Mitts by itself.
