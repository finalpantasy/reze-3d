# Cross-platform determinism
For the same inputs on the same system and executable, expect identical GLB bytes; across systems compare the same triangle/index data and vertex positions within 1e-9 m instead of file hashes (cache keys already include executable identity).
