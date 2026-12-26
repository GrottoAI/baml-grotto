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
   Put `// Modified by GrottoAI for baml-grotto (<year>-<month>)` on line 1 of each upstream file that you change for the first time: the license asks for it.
3. Merge after CI is green.
4. Tag the merge commit and push the tag:

   ```bash
   git fetch origin
   git tag -s v0.226.3.postN origin/main -m "baml-grotto 0.226.3.postN"
   git push origin v0.226.3.postN
   ```

5. Wait for the workflow, about 40 minutes.
   Check that PyPI shows 6 wheels, and that `pip install baml-grotto==0.226.3.postN` works in a new environment.

PyPI never accepts the same version twice.
If a release is bad, yank it on PyPI and publish the next `N`.
