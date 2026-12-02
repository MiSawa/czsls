[![crates.io](https://img.shields.io/crates/v/czsls.svg)](https://crates.io/crates/czsls)

# czsls

A [language server](https://microsoft.github.io/language-server-protocol/) for [cargo -Zscript](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#script)s, just until [rust-analyzer supports them officially](https://github.com/rust-lang/rust-analyzer/issues/15318).

## How it works

czsls runs rust-analyzer and tells it about the scripts open in the editor.
When czsls receives `textDocument/didOpen` with the language id `cargoscript`, `cargo-script`, or `cargo_script`, it changes the language id to `rust` and registers the script.
`textDocument/didClose` unregisters the script.

czsls passes each script to rust-analyzer in one of two settings.

- A script whose name ends in `.rs` goes into `linkedProjects`.
- Any other script goes into `detachedFiles`. This setting is undocumented. Unlike `linkedProjects`, it accepts a file of any name.

rust-analyzer adds `-Zscript` to its cargo commands only when the script name ends in `.rs`.
czsls adds `-Z script` to `cargo.extraArgs`, so the cargo commands for other scripts get the flag too.
rust-analyzer does not reload the workspace when only `detachedFiles` changes, so czsls sends `rust-analyzer/reloadWorkspace` after such a change.

rust-analyzer loads the whole directory of a cargo script.
czsls adds the other entries of that directory to `files.exclude` and `files.watcherExclude`, so a script in a large directory loads as fast as one in an empty directory.
czsls keeps the entries that you set in these two settings.

## Limitations

- `cargo check -Zscript` passes unstable flags to rustc, so diagnostics from checking need a nightly toolchain.
  On a stable toolchain, make rust-analyzer use nightly, or set `rust-analyzer.check.extraEnv` to `{ "RUSTC_BOOTSTRAP": "1" }`.
  `RUSTC_BOOTSTRAP` turns off rustc's stability guarantees, so use it at your own risk.
  Completion, hover, and goto-definition work on stable without either change.
- `detachedFiles` is not a documented setting, so a future rust-analyzer may change it.
- rust-analyzer treats a script in `detachedFiles` differently from one in `linkedProjects` in two places, so these limits apply to scripts whose names do not end in `.rs`.
  The test explorer cannot run their tests, because rust-analyzer handles `experimental/runTest` only for Cargo workspaces.
  With `cargo.buildScripts.invocationStrategy` set to `once`, rust-analyzer does not run their build scripts or build their proc macros.

## Test

`tests/e2e.rs` drives czsls and a real rust-analyzer over LSP with one script that ends in `.rs` and one that does not, and checks what the editor receives.
It needs rust-analyzer, and network access or a warm cargo registry cache, so `cargo test` skips it unless you pass `--ignored`.

```shell
cargo test -- --ignored
```

Set `CZSLS_BIN` to run the tests against another czsls binary.

## Install

czsls runs the `rust-analyzer` on your `PATH` unless you pass `--rust-analyzer` or set `CZSLS_RUST_ANALYZER`.

With Nix:

```shell
nix profile install github:MiSawa/czsls
```

With cargo:

```shell
cargo install czsls
```

## Uninstall

With Nix:

```shell
nix profile remove czsls
```

With cargo:

```shell
cargo uninstall czsls
```

## Example configuration

This configuration sets up czsls in [Neovim](https://github.com/neovim/neovim) 0.12.

```lua
-- Detect cargo scripts by their shebang, including scripts with the `.rs` extension.
vim.filetype.add({
  pattern = {
    ['.*'] = {
      function(_path, bufnr)
        local line = vim.api.nvim_buf_get_lines(bufnr, 0, 1, false)[1] or ''
        if vim.regex([[^#!.*\<cargo\>.*-Zscript]]):match_str(line) then
          return 'cargoscript'
        end
      end,
      { priority = math.huge },
    },
  },
})

-- Enable czsls where you enable your other language servers.
vim.lsp.enable({ 'czsls' })

-- after/lsp/czsls.lua

---@type vim.lsp.Config
return {
  -- Add `--rust-analyzer <path>`, or set `CZSLS_RUST_ANALYZER`, to use a specific rust-analyzer.
  -- See `czsls --help`.
  cmd = { 'czsls' },
  filetypes = { 'cargoscript' },
  root_dir = function(bufnr, on_dir)
    local fname = vim.api.nvim_buf_get_name(bufnr)
    on_dir(vim.fs.dirname(fname))
  end,
  settings = {
    -- Settings for the rust-analyzer that czsls runs.
    ['rust-analyzer'] = {
      imports = {
        group = {
          enable = true,
        },
        granularity = {
          enforce = true,
          group = 'crate',
        },
      },
      cargo = {
        buildScripts = {
          enable = true,
        },
      },
      procMacro = {
        enable = true,
      },
    },
  },
}
```

## Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed under the terms of both the Apache License, Version 2.0 and the MIT license without any additional terms or conditions.
