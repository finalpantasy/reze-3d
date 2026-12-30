# Workspace dependencies

Generated from Cargo manifests. From the workspace root, run

    cargo run --offline --locked --profile fast -p reze-daemon --example crate_map -- --write

Omit `-- --write` to check for drift. Each row lists direct normal dependencies
within the workspace. External, build and test dependencies are excluded.
Names omit the common `reze-` prefix. A dash means no local dependencies.

```text
arch           -> tex types
atlas          -> tex tex-gpu types uv
batch          -> id qa
bughunt        -> export geom ops protocol scene script types
check          -> qa
creature       -> -
daemon         -> atlas check creature export eyes files film geom io lsp mcp ops pbr-synth protocol render scene script ship tex text types view
export         -> files io ktx types
expr           -> ops types
eyes           -> files
farm           -> export geom ops qa render tex types
files          -> -
film           -> files view
geom           -> glyph io ops organic types uv
glyph          -> -
hot            -> -
id             -> -
io             -> files types
judge          -> qa
kernel-abi     -> -
kernel-cdylib  -> kernel-abi
ktx            -> tex types
lsp            -> script
mcp            -> check export eyes files film protocol qa render scene script tex types view
micro-kernel   -> -
mocap          -> types
ops            -> types
organic        -> types
pbr-synth      -> -
protocol       -> ops types
qa             -> types
render         -> files tex types
scene          -> creature export expr files geom kernel-abi ops protocol render tex types
script         -> arch creature expr files geom io mocap scene sim svg tex text thread types
ship           -> eyes files ktx tex types
sim            -> -
svg            -> types
tex            -> files text types
tex-gpu        -> tex text types
text           -> files
thread         -> types
types          -> id
uv             -> id
view           -> files
watch          -> types
```
