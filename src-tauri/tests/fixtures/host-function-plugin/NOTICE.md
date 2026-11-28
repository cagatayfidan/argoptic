# Fixture provenance

`module.wasm` in this directory is **not** built from this repository. It is
the prebuilt `test/host_function.wasm` shipped inside the published
`extism-pdk` crate (v1.4.1, https://crates.io/crates/extism-pdk), copied
verbatim. Using it avoids standing up a wasm32 build pipeline just to get a
real, non-trivial extism module for `src-tauri/tests/plugin_host_integration.rs`
to exercise — it already does exactly what that test needs: an exported
`count_vowels(input: String) -> Output` function that calls an imported host
function (`hello_world`, namespace `extism:host/user`) with a
`#[encoding(Json)]`-encoded struct argument and return value.

Source (also vendored from the same crate, for reference — not compiled by
this repository):
- `examples/host_function.rs` (the plugin side, exports `count_vowels`)
- `examples/host_function_host.rs` (the host side, defines `hello_world`,
  multiplies `count` by 10 — reimplemented independently by the plugin-host
  integration test rather than reused, since the real `hello_world` here is
  the main process over IPC, not this file)

`extism-pdk` is BSD-3-Clause licensed, copyright 2022 Dylibso, Inc. Per that
license's binary-redistribution clause, the copyright notice and disclaimer
are reproduced here:

> Copyright 2022 Dylibso, Inc.
>
> Redistribution and use in source and binary forms, with or without
> modification, are permitted provided that the following conditions are
> met:
>
> 1. Redistributions of source code must retain the above copyright notice,
>    this list of conditions and the following disclaimer.
> 2. Redistributions in binary form must reproduce the above copyright
>    notice, this list of conditions and the following disclaimer in the
>    documentation and/or other materials provided with the distribution.
> 3. Neither the name of the copyright holder nor the names of its
>    contributors may be used to endorse or promote products derived from
>    this software without specific prior written permission.
>
> THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
> IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO,
> THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
> PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
> CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
> EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
> PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
> PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
> LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
> NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
> SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

`manifest.json` in this directory is original to this repository (not from
`extism-pdk`), written to satisfy `src-tauri/src/manifest.rs`'s schema for
this test.
