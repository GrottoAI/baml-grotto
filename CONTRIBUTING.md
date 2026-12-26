# Contributing

`GrottoAI/baml-grotto` is an unofficial, internal maintenance fork of [BoundaryML/baml0](https://github.com/BoundaryML/baml0) (`0.226.3`) maintained by Grotto for our own production services.

**This repository is closed to external contributions.** External issues and pull requests are not accepted. For bug reports, feature requests, or contributions to BAML, please go to the upstream repositories:

- [BoundaryML/baml](https://github.com/BoundaryML/baml) (active BAML development)
- [BoundaryML/baml0](https://github.com/BoundaryML/baml0) (BAML v0 archive)

## Making a release (Grotto maintainers)

A release is a signed tag on `main`.
[`release-python.yml`](.github/workflows/release-python.yml) then builds and tests the wheels, publishes them to [PyPI](https://pypi.org/project/baml-grotto/) and makes the GitHub Release.
There is no PyPI token: PyPI trusts this workflow in the GitHub environment `pypi`.

1. In a pull request, raise `N` in all of these places:
   - `0.226.3+grotto.N` in `engine/Cargo.toml` (`[workspace.package]`), in `engine/Cargo.lock`, and in `engine/language_client_python/tests/smoke_test.py`.
   - `0.226.3.postN` in `engine/language_client_python/pyproject.toml` and in `engine/language_client_python/uv.lock`.
2. Describe the change under "Included fixes" in `engine/language_client_python/README.md`.
   When you change an upstream file for the first time, put the comment `Modified by GrottoAI for baml-grotto (<year>-<month>)` at its top, with `//` in Rust and `#` in Python, TOML and YAML: the license asks for it.
3. Merge after CI is green.
4. Tag the merge commit of that pull request, not just the newest `main`, and push the tag:

   ```bash
   sha=$(gh pr view <number> --repo GrottoAI/baml-grotto --json mergeCommit --jq .mergeCommit.oid)
   git fetch origin
   git tag -s v0.226.3.postN "$sha" -m "baml-grotto 0.226.3.postN"
   git push origin v0.226.3.postN
   ```

5. Wait for the workflow, about 40 minutes.
   Check that PyPI shows 6 wheels, and that `pip install baml-grotto==0.226.3.postN` works in a new environment.
6. Raise the version in the repositories that use it.
   In `GrottoAI/exploration`, search for `baml-grotto==` and run `uv lock` in `leasing/`.

If the workflow fails for a reason outside the code, use "Re-run failed jobs": it skips wheels that are already on PyPI.
If the code needs a fix, publish the next `N`: PyPI never accepts the same file twice, and a tag must not move.
If a published release is bad, yank it on PyPI (only an owner of the project can) and publish the next `N`.
