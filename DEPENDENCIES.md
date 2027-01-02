# Dependencies

Every library the Paritas runtime (`paritas`: the array, the server, the
command line and the web interface) is built from, for tracking
vulnerabilities: check the crates and versions below against advisories
([RustSec](https://rustsec.org/), or `cargo audit` in this folder).

**Generated** by `tools/deps/update-deps.py`: do not edit by hand. Run it
after any change to a `Cargo.toml` or `Cargo.lock` and commit the result
with the change; `--check` fails when this file is out of date. The web
interface (`crates/paritas-web/assets`) uses no JavaScript or CSS
libraries. The programs the server runs (Samba, NFS, mergerfs, smartctl,
mount tools) come with the OS: see ParitasOS's `DEPENDENCIES.md`.

## Rust crates (paritas-cli, paritas-core, paritas-web, paritasd)

274 packages from `Cargo.lock`. *Shipped*: *yes* if it is built
into the program that ships (x86_64-unknown-linux-gnu); *build* if it only
runs while building it (build scripts, code generators); *no* if it
is for tests or other platforms only.

| Crate | Version | Source | License | Used by | Kind | Platforms | Shipped |
|---|---|---|---|---|---|---|---|
| adler2 | 2.0.1 | crates.io | 0BSD OR MIT OR Apache-2.0 | miniz_oxide | normal | all | yes |
| aho-corasick | 1.1.5 | crates.io | Unlicense OR MIT | regex, regex-automata | normal | all | build |
| anstream | 1.0.1 | crates.io | MIT OR Apache-2.0 | clap_builder | normal | all | yes |
| anstyle | 1.0.15 | crates.io | MIT OR Apache-2.0 | anstream, anstyle-wincon, clap_builder | normal | all | yes |
| anstyle-parse | 1.0.1 | crates.io | MIT OR Apache-2.0 | anstream | normal | all | yes |
| anstyle-query | 1.1.6 | crates.io | MIT OR Apache-2.0 | anstream | normal | all | yes |
| anstyle-wincon | 3.0.12 | crates.io | MIT OR Apache-2.0 | anstream | normal | Windows | no |
| anyhow | 1.0.105 | crates.io | MIT OR Apache-2.0 | libublk-rs-sys | build | all | build |
| argon2 | 0.5.3 | crates.io | MIT OR Apache-2.0 | paritas-web | normal | all | yes |
| asn1-rs | 0.7.2 | crates.io | MIT OR Apache-2.0 | der-parser, oid-registry, x509-parser | normal | all | yes |
| asn1-rs-derive | 0.6.0 | crates.io | MIT OR Apache-2.0 | asn1-rs | normal | all | yes |
| asn1-rs-impl | 0.2.0 | crates.io | MIT/Apache-2.0 | asn1-rs | normal | all | yes |
| async-channel | 2.5.0 | crates.io | Apache-2.0 OR MIT | async-process, blocking, smol | normal | all, cfg(any(windows, target_os = "linux")) | yes |
| async-executor | 1.14.1 | crates.io | Apache-2.0 OR MIT | smol | normal | all | yes |
| async-fs | 2.3.0 | crates.io | Apache-2.0 OR MIT | smol | normal | all | yes |
| async-io | 2.6.0 | crates.io | Apache-2.0 OR MIT | async-net, async-process, async-signal, smol | normal | Unix, all | yes |
| async-lock | 3.5.0 | crates.io | Apache-2.0 OR MIT | async-fs, async-process, async-signal, libublk, smol | normal | Unix, Windows, all | yes |
| async-net | 2.0.0 | crates.io | Apache-2.0 OR MIT | smol | normal | all | yes |
| async-process | 2.6.0 | crates.io | Apache-2.0 OR MIT | smol | normal | cfg(not(target_os = "espidf")) | yes |
| async-signal | 0.2.15 | crates.io | Apache-2.0 OR MIT | async-process | normal | Unix | yes |
| async-task | 4.8.0 | crates.io | Apache-2.0 OR MIT | async-executor, async-process, blocking | normal | all, cfg(any(windows, target_os = "linux")) | yes |
| atomic-waker | 1.1.2 | crates.io | Apache-2.0 OR MIT | async-signal, hyper, piper | normal | Windows, all | yes |
| autocfg | 1.5.1 | crates.io | Apache-2.0 OR MIT | async-io, num-traits | build | all | build |
| aws-lc-rs | 1.20.0 | crates.io | ISC AND (Apache-2.0 OR ISC) | paritas-web, paritasd, rcgen, rustls, rustls-webpki, x509-parser | normal | all | yes |
| aws-lc-sys | 0.48.0 | crates.io | ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | aws-lc-rs | normal | all | yes |
| base64 | 0.22.1 | crates.io | MIT OR Apache-2.0 | paritasd, pem | normal | all | yes |
| base64 | 0.23.1 | crates.io | MIT OR Apache-2.0 | email-encoding, lettre, ureq, ureq-proto | normal | all | yes |
| base64ct | 1.8.3 | crates.io | Apache-2.0 OR MIT | argon2, password-hash | normal | all | yes |
| bindgen | 0.69.5 | crates.io | BSD-3-Clause | io-uring, libublk-rs-sys | build | all | build |
| bit-set | 0.8.0 | crates.io | Apache-2.0 OR MIT | proptest | normal | all | no |
| bit-vec | 0.8.0 | crates.io | Apache-2.0 OR MIT | bit-set, proptest | normal | all | no |
| bitflags | 2.13.2 | crates.io | MIT OR Apache-2.0 | bindgen, dispatch2, io-uring, libublk, nix, proptest, rustix | normal | all | yes |
| bitmaps | 3.2.1 | crates.io | MPL-2.0+ | libublk | normal | all | yes |
| blake2 | 0.10.6 | crates.io | MIT OR Apache-2.0 | argon2 | normal | all | yes |
| block-buffer | 0.10.4 | crates.io | MIT OR Apache-2.0 | digest | normal | all | yes |
| block2 | 0.6.2 | crates.io | MIT | dispatch2 | normal | all | yes |
| blocking | 1.7.0 | crates.io | Apache-2.0 OR MIT | async-fs, async-net, async-process, smol | normal | Windows, all | yes |
| bumpalo | 3.20.4 | crates.io | MIT OR Apache-2.0 | wasm-bindgen-macro-support, zopfli | normal | all | yes |
| bytes | 1.12.2 | crates.io | MIT | http, http-body, http-body-util, hyper, hyper-util, paritas-web | normal | all | yes |
| cc | 1.14.0 | crates.io | MIT OR Apache-2.0 | aws-lc-sys, cmake, ring | build, normal | all | build |
| cexpr | 0.6.0 | crates.io | Apache-2.0/MIT | bindgen | normal | all | build |
| cfg-if | 1.0.5 | crates.io | MIT OR Apache-2.0 | async-io, async-process, async-signal, crc32fast, getrandom, hostname, io-uring, js-sys, libloading, nix, polling, ring, wasm-bindgen | normal | Unix, all | yes |
| cfg_aliases | 0.2.2 | crates.io | MIT | nix | build | all | build |
| clang-sys | 1.9.1 | crates.io | Apache-2.0 | bindgen | normal | all | build |
| clap | 4.6.10 | crates.io | MIT OR Apache-2.0 | paritas-cli | normal | all | yes |
| clap_builder | 4.6.10 | crates.io | MIT OR Apache-2.0 | clap | normal | all | yes |
| clap_derive | 4.6.9 | crates.io | MIT OR Apache-2.0 | clap | normal | all | yes |
| clap_lex | 1.1.2 | crates.io | MIT OR Apache-2.0 | clap_builder | normal | all | yes |
| cmake | 0.1.58 | crates.io | MIT OR Apache-2.0 | aws-lc-sys | build | all | build |
| colorchoice | 1.0.6 | crates.io | MIT OR Apache-2.0 | anstream | normal | all | yes |
| concurrent-queue | 2.5.0 | crates.io | Apache-2.0 OR MIT | async-channel, async-executor, async-io, polling | normal | Windows, all | yes |
| constant_time_eq | 0.6.2 | crates.io | CC0-1.0 OR MIT-0 OR Apache-2.0 | zip | normal | all | yes |
| cpufeatures | 0.2.17 | crates.io | MIT OR Apache-2.0 | argon2 | normal | cfg(any(target_arch = "x86", target_arch = "x86_64")) | yes |
| crc32fast | 1.5.6 | crates.io | MIT OR Apache-2.0 | flate2, zip, zopfli | normal | all | yes |
| crossbeam-utils | 0.8.23 | crates.io | MIT OR Apache-2.0 | concurrent-queue | normal | all | yes |
| crypto-common | 0.1.7 | crates.io | MIT OR Apache-2.0 | digest | normal | all | yes |
| ctrlc | 3.5.4 | crates.io | MIT OR Apache-2.0 | paritas-cli | normal | all | yes |
| darling | 0.21.3 | crates.io | MIT | derive_setters | normal | all | yes |
| darling_core | 0.21.3 | crates.io | MIT | darling, darling_macro | normal | all | yes |
| darling_macro | 0.21.3 | crates.io | MIT | darling | normal | all | yes |
| data-encoding | 2.11.1 | crates.io | MIT | x509-parser | normal | all | yes |
| der-parser | 10.0.0 | crates.io | MIT OR Apache-2.0 | x509-parser | normal | all | yes |
| deranged | 0.5.9 | crates.io | MIT OR Apache-2.0 | time | normal | all | yes |
| derive_setters | 0.1.9 | crates.io | MIT/Apache-2.0 | libublk | normal | all | yes |
| digest | 0.10.7 | crates.io | MIT OR Apache-2.0 | blake2 | normal | all | yes |
| dispatch2 | 0.3.1 | crates.io | Zlib OR Apache-2.0 OR MIT | ctrlc | normal | cfg(target_vendor = "apple") | yes |
| displaydoc | 0.2.7 | crates.io | MIT OR Apache-2.0 | asn1-rs, der-parser, icu_collections, icu_locale_core, icu_provider, tinystr, zerotrie | normal | all | yes |
| dunce | 1.0.5 | crates.io | CC0-1.0 OR MIT-0 OR Apache-2.0 | aws-lc-sys | build | all | build |
| either | 1.19.0 | crates.io | MIT OR Apache-2.0 | itertools, which | normal | all | build |
| email-encoding | 0.4.4 | crates.io | MIT OR Apache-2.0 | lettre | normal | all | yes |
| email_address | 0.2.10 | crates.io | MIT OR Apache-2.0 | lettre | normal | all | yes |
| equivalent | 1.0.3 | crates.io | Apache-2.0 OR MIT | indexmap | normal | all | yes |
| errno | 0.3.15 | crates.io | MIT OR Apache-2.0 | rustix, signal-hook-registry | normal | Windows, all, cfg(all(not(rustix_use_libc), not(miri), target_os = "linux", any(target_endian = "little", any(target_arch = "s390x", target_arch = "powerpc")), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc"), all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64")))), cfg(all(not(rustix_use_libc), not(miri), target_os = "linux", any(target_endian = "little", target_arch = "s390x"), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64")))), cfg(all(not(windows), any(rustix_use_libc, miri, not(all(target_os = "linux", any(target_endian = "little", any(target_arch = "s390x", target_arch = "powerpc")), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc"), all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64"))))))), cfg(all(not(windows), any(rustix_use_libc, miri, not(all(target_os = "linux", any(target_endian = "little", target_arch = "s390x"), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64"))))))) | yes |
| event-listener | 5.4.2 | crates.io | Apache-2.0 OR MIT | async-lock, async-process, event-listener-strategy | normal | all | yes |
| event-listener-strategy | 0.5.4 | crates.io | Apache-2.0 OR MIT | async-channel, async-lock | normal | all | yes |
| fastrand | 2.5.0 | crates.io | Apache-2.0 OR MIT | async-executor, futures-lite, lettre, piper, tempfile | normal | all | yes |
| find-msvc-tools | 0.1.18 | crates.io | MIT OR Apache-2.0 | cc | normal | all | build |
| flate2 | 1.1.11 | crates.io | MIT OR Apache-2.0 | paritasd, zip | normal | all | yes |
| fnv | 1.0.7 | crates.io | Apache-2.0 / MIT | darling_core, rusty-fork | normal | all | yes |
| form_urlencoded | 1.2.3 | crates.io | MIT OR Apache-2.0 | url | normal | all | yes |
| futures-core | 0.3.34 | crates.io | MIT OR Apache-2.0 | async-channel, async-signal, futures-lite, http-body-util, hyper | normal | all | yes |
| futures-io | 0.3.34 | crates.io | MIT OR Apache-2.0 | async-io, async-signal, blocking, futures-lite, piper | normal | Unix, all | yes |
| futures-lite | 2.7.0 | crates.io | Apache-2.0 OR MIT | async-executor, async-fs, async-io, async-net, async-process, blocking, smol | normal | all, cfg(target_family = "wasm") | yes |
| futures-timer | 3.0.4 | crates.io | MIT/Apache-2.0 | libublk | normal | all | yes |
| generic-array | 0.14.7 | crates.io | MIT | block-buffer, crypto-common | normal | all | yes |
| getrandom | 0.2.17 | crates.io | MIT OR Apache-2.0 | ring | normal | all | yes |
| getrandom | 0.3.4 | crates.io | MIT OR Apache-2.0 | paritas-web, paritasd, rand_core | normal | all | yes |
| getrandom | 0.4.4 | crates.io | MIT OR Apache-2.0 | jobserver, tempfile, zip | normal | Windows, cfg(any(unix, windows, target_os = "wasi")), cfg(not(target_arch = "wasm32")), cfg(target_arch = "wasm32") | yes |
| glob | 0.3.4 | crates.io | MIT OR Apache-2.0 | clang-sys | build, normal | all | build |
| hashbrown | 0.17.2 | crates.io | MIT OR Apache-2.0 | indexmap | normal | all | yes |
| heck | 0.5.0 | crates.io | MIT OR Apache-2.0 | clap_derive | normal | all | yes |
| hermit-abi | 0.5.3 | crates.io | MIT OR Apache-2.0 | polling | normal | cfg(target_os = "hermit") | yes |
| home | 0.5.11 | crates.io | MIT OR Apache-2.0 | which | normal | cfg(any(windows, unix, target_os = "redox")) | build |
| hostname | 0.4.2 | crates.io | MIT | lettre | normal | all | yes |
| http | 1.6.0 | crates.io | MIT OR Apache-2.0 | http-body, http-body-util, hyper, hyper-util, ureq-proto | normal | all | yes |
| http-body | 1.1.0 | crates.io | MIT | http-body-util, hyper, hyper-util | normal | all | yes |
| http-body-util | 0.1.5 | crates.io | MIT | paritas-web | normal | all | yes |
| httparse | 1.10.1 | crates.io | MIT OR Apache-2.0 | hyper, ureq-proto | normal | all | yes |
| httpdate | 1.0.3 | crates.io | MIT OR Apache-2.0 | hyper, lettre | normal | all | yes |
| hyper | 1.13.1 | crates.io | MIT | hyper-util, paritas-web | normal | all | yes |
| hyper-util | 0.1.22 | crates.io | MIT | paritas-web | normal | all | yes |
| icu_collections | 2.1.1 | crates.io | Unicode-3.0 | icu_normalizer, icu_properties | normal | all | yes |
| icu_locale_core | 2.1.1 | crates.io | Unicode-3.0 | icu_properties, icu_provider | normal | all | yes |
| icu_normalizer | 2.1.1 | crates.io | Unicode-3.0 | idna_adapter | normal | all | yes |
| icu_normalizer_data | 2.1.1 | crates.io | Unicode-3.0 | icu_normalizer | normal | all | yes |
| icu_properties | 2.1.2 | crates.io | Unicode-3.0 | icu_normalizer, idna_adapter | normal | all | yes |
| icu_properties_data | 2.1.2 | crates.io | Unicode-3.0 | icu_properties | normal | all | yes |
| icu_provider | 2.1.1 | crates.io | Unicode-3.0 | icu_normalizer, icu_properties | normal | all | yes |
| ident_case | 1.0.1 | crates.io | MIT/Apache-2.0 | darling_core | normal | all | yes |
| idna | 1.1.0 | crates.io | MIT OR Apache-2.0 | lettre, url | normal | all | yes |
| idna_adapter | 1.2.1 | crates.io | Apache-2.0 OR MIT | idna | normal | all | yes |
| indexmap | 2.15.0 | crates.io | Apache-2.0 OR MIT | zip | normal | all | yes |
| io-uring | 0.7.17 | crates.io | MIT OR Apache-2.0 | libublk, paritasd | normal | Linux, cfg(not(target_arch = "s390x")), cfg(target_arch = "s390x") | yes |
| is_terminal_polyfill | 1.70.2 | crates.io | MIT OR Apache-2.0 | anstream | normal | all | yes |
| itertools | 0.12.1 | crates.io | MIT OR Apache-2.0 | bindgen | normal | all | build |
| itoa | 1.0.19 | crates.io | MIT OR Apache-2.0 | http, hyper, serde_json, time | normal | all | yes |
| jobserver | 0.1.35 | crates.io | MIT OR Apache-2.0 | cc | normal | all | build |
| js-sys | 0.3.107 | crates.io | MIT OR Apache-2.0 | getrandom | normal | cfg(all(target_family = "wasm", any(target_os = "unknown", target_os = "none"), target_feature = "atomics")) | yes |
| lazy_static | 1.5.1 | crates.io | MIT OR Apache-2.0 | bindgen, x509-parser | normal | all | yes |
| lazycell | 1.3.0 | crates.io | MIT/Apache-2.0 | bindgen | normal | all | build |
| lettre | 0.11.26 | crates.io | MIT | paritasd | normal | all | yes |
| libc | 0.2.191 | crates.io | MIT OR Apache-2.0 | cc, clang-sys, cpufeatures, dispatch2, errno, getrandom, hostname, io-uring, jobserver, libublk, libublk-rs-sys, mio, nix, paritas-cli, paritasd, ring, rpassword, rtoolbox, rustix, signal-hook-registry, socket2, tokio, wait-timeout, zip | normal | Linux, Unix, aarch64-linux-android, all, cfg(all(all(target_arch = "aarch64", target_endian = "little"), target_vendor = "apple", any(target_os = "ios", target_os = "macos", target_os = "tvos", target_os = "visionos", target_os = "watchos"))), cfg(all(any(all(target_arch = "aarch64", target_endian = "little"), all(target_arch = "arm", target_endian = "little")), any(target_os = "android", target_os = "linux"))), cfg(all(any(target_os = "linux", target_os = "android"), not(any(all(target_os = "linux", target_env = ""), getrandom_backend = "custom", getrandom_backend = "linux_raw", getrandom_backend = "rdrand", getrandom_backend = "rndr")))), cfg(all(not(rustix_use_libc), not(miri), target_os = "linux", any(target_endian = "little", any(target_arch = "s390x", target_arch = "powerpc")), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc"), all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64")))), cfg(all(not(rustix_use_libc), not(miri), target_os = "linux", any(target_endian = "little", target_arch = "s390x"), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64")))), cfg(all(not(windows), any(rustix_use_libc, miri, not(all(target_os = "linux", any(target_endian = "little", any(target_arch = "s390x", target_arch = "powerpc")), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc"), all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64"))))))), cfg(all(not(windows), any(rustix_use_libc, miri, not(all(target_os = "linux", any(target_endian = "little", target_arch = "s390x"), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64"))))))), cfg(all(target_arch = "aarch64", target_os = "linux")), cfg(all(target_arch = "aarch64", target_vendor = "apple")), cfg(all(target_arch = "loongarch64", target_os = "linux")), cfg(all(tokio_unstable, target_os = "linux")), cfg(any(target_os = "dragonfly", target_os = "freebsd", target_os = "hurd", target_os = "illumos", target_os = "cygwin", all(target_os = "horizon", target_arch = "arm"))), cfg(any(target_os = "dragonfly", target_os = "freebsd", target_os = "hurd", target_os = "illumos", target_os = "cygwin", target_os = "nuttx", all(target_os = "horizon", target_arch = "arm"))), cfg(any(target_os = "haiku", target_os = "nto", target_os = "aix", target_os = "qnx")), cfg(any(target_os = "haiku", target_os = "redox", target_os = "nto", target_os = "aix")), cfg(any(target_os = "ios", target_os = "visionos", target_os = "watchos", target_os = "tvos")), cfg(any(target_os = "macos", target_os = "ios", target_os = "visionos", target_os = "watchos", target_os = "tvos")), cfg(any(target_os = "macos", target_os = "openbsd", target_os = "vita", target_os = "emscripten")), cfg(any(target_os = "openbsd", target_os = "vita", target_os = "emscripten")), cfg(any(unix, target_os = "hermit", target_os = "wasi")), cfg(any(unix, target_os = "redox")), cfg(any(unix, target_os = "wasi")), cfg(target_os = "hermit"), cfg(target_os = "netbsd"), cfg(target_os = "redox"), cfg(target_os = "solaris"), cfg(target_os = "vxworks"), cfg(target_os = "wasi") | yes |
| libloading | 0.8.9 | crates.io | ISC | clang-sys | normal | all | build |
| libublk | 0.4.9 | crates.io | MIT OR Apache-2.0 | paritasd | normal | Linux | yes |
| libublk-rs-sys | 0.1.2 | crates.io | MIT OR Apache-2.0 | libublk | normal | all | yes |
| linux-raw-sys | 0.12.1 | crates.io | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | rustix | normal | cfg(all(any(target_os = "linux", target_os = "android"), any(rustix_use_libc, miri, not(all(target_os = "linux", any(target_endian = "little", any(target_arch = "s390x", target_arch = "powerpc")), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc"), all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64"))))))), cfg(all(not(rustix_use_libc), not(miri), target_os = "linux", any(target_endian = "little", any(target_arch = "s390x", target_arch = "powerpc")), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc"), all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64")))) | yes |
| linux-raw-sys | 0.4.15 | crates.io | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | rustix | normal | cfg(all(any(target_os = "android", target_os = "linux"), any(rustix_use_libc, miri, not(all(target_os = "linux", any(target_endian = "little", target_arch = "s390x"), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64"))))))), cfg(all(not(rustix_use_libc), not(miri), target_os = "linux", any(target_endian = "little", target_arch = "s390x"), any(target_arch = "arm", all(target_arch = "aarch64", target_pointer_width = "64"), target_arch = "riscv64", all(rustix_use_experimental_asm, target_arch = "powerpc64"), all(rustix_use_experimental_asm, target_arch = "s390x"), all(rustix_use_experimental_asm, target_arch = "mips"), all(rustix_use_experimental_asm, target_arch = "mips32r6"), all(rustix_use_experimental_asm, target_arch = "mips64"), all(rustix_use_experimental_asm, target_arch = "mips64r6"), target_arch = "x86", all(target_arch = "x86_64", target_pointer_width = "64")))) | build |
| litemap | 0.8.3 | crates.io | Unicode-3.0 | icu_locale_core | normal | all | yes |
| log | 0.4.35 | crates.io | MIT OR Apache-2.0 | bindgen, libublk, rustls, ureq, ureq-proto, zopfli | normal | all | yes |
| memchr | 2.8.4 | crates.io | Unlicense OR MIT | aho-corasick, email-encoding, nom, regex, regex-automata, serde_json, zip | normal | all | yes |
| mime | 0.3.18 | crates.io | MIT OR Apache-2.0 | lettre | normal | all | yes |
| minimal-lexical | 0.2.1 | crates.io | MIT/Apache-2.0 | nom | normal | all | yes |
| miniz_oxide | 0.9.1 | crates.io | MIT OR Zlib OR Apache-2.0 | flate2 | normal | all | yes |
| mio | 1.2.6 | crates.io | MIT | tokio | normal | all, cfg(all(tokio_unstable, target_os = "linux")) | yes |
| nix | 0.32.0 | crates.io | MIT | ctrlc, zip | normal | Unix, cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly")) | yes |
| nom | 7.1.3 | crates.io | MIT | asn1-rs, cexpr, der-parser, rusticata-macros, x509-parser | normal | all | yes |
| nom | 8.0.0 | crates.io | MIT | lettre | normal | all | yes |
| num-bigint | 0.4.8 | crates.io | MIT OR Apache-2.0 | der-parser | normal | all | yes |
| num-conv | 0.2.2 | crates.io | MIT OR Apache-2.0 | time, time-macros | normal | all | yes |
| num-integer | 0.1.47 | crates.io | MIT OR Apache-2.0 | num-bigint | normal | all | yes |
| num-traits | 0.2.19 | crates.io | MIT OR Apache-2.0 | asn1-rs, der-parser, num-bigint, num-integer, proptest | normal | all | yes |
| objc2 | 0.6.5 | crates.io | MIT | block2, dispatch2 | normal | all | yes |
| objc2-encode | 4.1.0 | crates.io | MIT | objc2 | normal | all | yes |
| oid-registry | 0.8.1 | crates.io | MIT OR Apache-2.0 | x509-parser | normal | all | yes |
| once_cell | 1.21.4 | crates.io | MIT OR Apache-2.0 | rustls, tempfile, which | normal | Windows, all | yes |
| once_cell_polyfill | 1.70.2 | crates.io | MIT OR Apache-2.0 | anstyle-wincon | normal | Windows | no |
| parking | 2.2.1 | crates.io | Apache-2.0 OR MIT | async-io, event-listener, futures-lite | normal | all, cfg(not(target_family = "wasm")) | yes |
| password-hash | 0.5.0 | crates.io | MIT OR Apache-2.0 | argon2 | normal | all | yes |
| pem | 3.0.6 | crates.io | MIT | rcgen | normal | all | yes |
| percent-encoding | 2.3.2 | crates.io | MIT OR Apache-2.0 | form_urlencoded, lettre, ureq, url | normal | all | yes |
| pin-project-lite | 0.2.19 | crates.io | Apache-2.0 OR MIT | async-channel, async-executor, async-lock, event-listener, event-listener-strategy, futures-lite, http-body-util, hyper, hyper-util, polling, tokio | normal | Windows, all | yes |
| piper | 0.2.5 | crates.io | MIT OR Apache-2.0 | blocking | normal | all | yes |
| pkg-config | 0.3.34 | crates.io | MIT OR Apache-2.0 | aws-lc-sys | build | Unix | build |
| polling | 3.12.0 | crates.io | Apache-2.0 OR MIT | async-io | normal | all | yes |
| potential_utf | 0.1.6 | crates.io | Unicode-3.0 | icu_collections | normal | all | yes |
| powerfmt | 0.2.1 | crates.io | MIT OR Apache-2.0 | deranged, time | normal | all | yes |
| ppv-lite86 | 0.2.21 | crates.io | MIT OR Apache-2.0 | rand_chacha | normal | all | no |
| prettyplease | 0.2.37 | crates.io | MIT OR Apache-2.0 | bindgen | normal | all | build |
| proc-macro2 | 1.0.107 | crates.io | MIT OR Apache-2.0 | asn1-rs-derive, asn1-rs-impl, bindgen, clap_derive, darling_core, derive_setters, displaydoc, prettyplease, quote, serde_derive, syn, synstructure, thiserror-impl, tokio-macros, wasm-bindgen-macro-support, yoke-derive, zerocopy-derive, zerofrom-derive, zeroize_derive, zerovec-derive | normal | all | yes |
| proptest | 1.11.0 | crates.io | MIT OR Apache-2.0 | paritas-core | dev | all | no |
| quick-error | 1.2.3 | crates.io | MIT/Apache-2.0 | rusty-fork | normal | all | no |
| quote | 1.0.47 | crates.io | MIT OR Apache-2.0 | asn1-rs-derive, asn1-rs-impl, bindgen, clap_derive, darling_core, darling_macro, derive_setters, displaydoc, serde_derive, syn, synstructure, thiserror-impl, tokio-macros, wasm-bindgen-macro, wasm-bindgen-macro-support, yoke-derive, zerocopy-derive, zerofrom-derive, zeroize_derive, zerovec-derive | normal | all | yes |
| quoted_printable | 0.5.2 | crates.io | 0BSD | lettre | normal | all | yes |
| r-efi | 5.3.0 | crates.io | MIT OR Apache-2.0 OR LGPL-2.1-or-later | getrandom | normal | cfg(all(target_os = "uefi", getrandom_backend = "efi_rng")) | yes |
| r-efi | 7.2.0 | crates.io | MIT OR Apache-2.0 OR LGPL-2.1-or-later | getrandom | normal | cfg(all(target_os = "uefi", getrandom_backend = "efi_rng")) | yes |
| rand | 0.9.5 | crates.io | MIT OR Apache-2.0 | proptest | normal | all | no |
| rand_chacha | 0.9.0 | crates.io | MIT OR Apache-2.0 | proptest, rand | normal | all | no |
| rand_core | 0.6.4 | crates.io | MIT OR Apache-2.0 | password-hash | normal | all | yes |
| rand_core | 0.9.5 | crates.io | MIT OR Apache-2.0 | rand, rand_chacha, rand_xorshift | normal | all | no |
| rand_xorshift | 0.4.0 | crates.io | MIT OR Apache-2.0 | proptest | normal | all | no |
| rcgen | 0.14.7 | crates.io | MIT OR Apache-2.0 | paritas-web, paritasd | normal | all | yes |
| regex | 1.13.2 | crates.io | MIT OR Apache-2.0 | bindgen, libublk-rs-sys | build, normal | all | build |
| regex-automata | 0.4.19 | crates.io | MIT OR Apache-2.0 | regex | normal | all | build |
| regex-syntax | 0.8.12 | crates.io | MIT OR Apache-2.0 | proptest, regex, regex-automata | normal | all | build |
| ring | 0.17.14 | crates.io | Apache-2.0 AND ISC | paritasd, rustls-webpki | normal | all | yes |
| rpassword | 7.5.5 | crates.io | Apache-2.0 | paritas-cli | normal | all | yes |
| rtoolbox | 0.0.6 | crates.io | Apache-2.0 | rpassword | normal | all | yes |
| rustc-hash | 1.1.0 | crates.io | Apache-2.0/MIT | bindgen | normal | all | build |
| rusticata-macros | 4.1.0 | crates.io | MIT/Apache-2.0 | asn1-rs, der-parser, x509-parser | normal | all | yes |
| rustix | 0.38.44 | crates.io | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | which | normal | all | build |
| rustix | 1.1.6 | crates.io | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | async-io, async-process, async-signal, polling, tempfile | normal | Unix, all, cfg(any(unix, target_os = "fuchsia", target_os = "vxworks")), cfg(any(unix, target_os = "wasi")) | yes |
| rustls | 0.23.49 | crates.io | Apache-2.0 OR ISC OR MIT | lettre, paritas-web, tokio-rustls, ureq | normal | all | yes |
| rustls-pki-types | 1.16.0 | crates.io | MIT OR Apache-2.0 | rcgen, rustls, rustls-webpki, ureq, webpki-roots | normal | all | yes |
| rustls-webpki | 0.103.17 | crates.io | ISC | rustls | normal | all | yes |
| rustversion | 1.0.23 | crates.io | MIT OR Apache-2.0 | constant_time_eq, wasm-bindgen | build | all | build |
| rusty-fork | 0.3.1 | crates.io | MIT/Apache-2.0 | proptest | normal | all | no |
| serde | 1.0.230 | crates.io | MIT OR Apache-2.0 | libublk, libublk-rs-sys, paritasd, serde_json, url | normal | all, cfg(any()) | yes |
| serde_core | 1.0.230 | crates.io | MIT OR Apache-2.0 | pem, serde, serde_json, time | normal | all | yes |
| serde_derive | 1.0.230 | crates.io | MIT OR Apache-2.0 | serde, serde_core | normal | all, cfg(any()) | yes |
| serde_json | 1.0.157 | crates.io | MIT OR Apache-2.0 | libublk, paritas-web, paritasd | normal | all | yes |
| shlex | 1.3.0 | crates.io | MIT OR Apache-2.0 | bindgen | normal | all | build |
| shlex | 2.0.1 | crates.io | MIT OR Apache-2.0 | cc | normal | all | build |
| signal-hook-registry | 1.4.9 | crates.io | MIT OR Apache-2.0 | async-signal | normal | Unix | yes |
| simd-adler32 | 0.3.10 | crates.io | MIT | miniz_oxide, zopfli | normal | all | yes |
| slab | 0.4.12 | crates.io | MIT | async-executor, async-io, async-signal, libublk | normal | Windows, all | yes |
| smallvec | 1.16.6 | crates.io | MIT OR Apache-2.0 | hyper, icu_normalizer, idna | normal | all | yes |
| smol | 2.0.2 | crates.io | Apache-2.0 OR MIT | libublk | normal | all | yes |
| socket2 | 0.6.7 | crates.io | MIT OR Apache-2.0 | lettre, tokio | normal | all, cfg(any(not(target_family = "wasm"), target_os = "emscripten", all(target_os = "wasi", not(target_env = "p1")))) | yes |
| stable_deref_trait | 1.2.1 | crates.io | MIT OR Apache-2.0 | yoke | normal | all | yes |
| strsim | 0.11.1 | crates.io | MIT | clap_builder, darling_core | normal | all | yes |
| subtle | 2.6.1 | crates.io | BSD-3-Clause | digest, password-hash, rustls | normal | all | yes |
| syn | 2.0.119 | crates.io | MIT OR Apache-2.0 | asn1-rs-derive, asn1-rs-impl, bindgen, darling_core, darling_macro, derive_setters, prettyplease, synstructure, thiserror-impl, zerocopy-derive, zeroize_derive | normal | all | yes |
| syn | 3.0.10 | crates.io | MIT OR Apache-2.0 | clap_derive, displaydoc, serde_derive, synstructure, thiserror-impl, tokio-macros, wasm-bindgen-macro-support, yoke-derive, zerofrom-derive, zerovec-derive | normal | all | yes |
| synstructure | 0.13.2 | crates.io | MIT | asn1-rs-derive | normal | all | yes |
| synstructure | 0.14.0 | crates.io | MIT | yoke-derive, zerofrom-derive | normal | all | yes |
| tempfile | 3.27.0 | crates.io | MIT OR Apache-2.0 | proptest, rusty-fork | normal | all | no |
| thiserror | 1.0.69 | crates.io | MIT OR Apache-2.0 | libublk | normal | all | yes |
| thiserror | 2.0.21 | crates.io | MIT OR Apache-2.0 | asn1-rs, x509-parser | normal | all | yes |
| thiserror-impl | 1.0.69 | crates.io | MIT OR Apache-2.0 | thiserror | normal | all | yes |
| thiserror-impl | 2.0.21 | crates.io | MIT OR Apache-2.0 | thiserror | normal | all | yes |
| time | 0.3.47 | crates.io | MIT OR Apache-2.0 | asn1-rs, rcgen, x509-parser, yasna | normal | all | yes |
| time-core | 0.1.8 | crates.io | MIT OR Apache-2.0 | time, time-macros | normal | all | yes |
| time-macros | 0.2.27 | crates.io | MIT OR Apache-2.0 | time | normal | all | yes |
| tinystr | 0.8.5 | crates.io | Unicode-3.0 | icu_locale_core | normal | all | yes |
| tokio | 1.54.2 | crates.io | MIT | http-body-util, hyper, hyper-util, lettre, paritas-web, tokio-rustls | normal | all, cfg(not(any(target_family = "wasm", target_os = "fuchsia"))) | yes |
| tokio-macros | 2.7.2 | crates.io | MIT | tokio | normal | all | yes |
| tokio-rustls | 0.26.6 | crates.io | MIT OR Apache-2.0 | paritas-web | normal | all | yes |
| typed-path | 0.13.0 | crates.io | MIT OR Apache-2.0 | zip | normal | all | yes |
| typenum | 1.20.1 | crates.io | MIT OR Apache-2.0 | crypto-common, generic-array | normal | all | yes |
| unarray | 0.1.4 | crates.io | MIT OR Apache-2.0 | proptest | normal | all | no |
| unicode-ident | 1.0.27 | crates.io | (MIT OR Apache-2.0) AND Unicode-3.0 | proc-macro2, syn, wasm-bindgen-shared | normal | all | yes |
| untrusted | 0.7.1 | crates.io | ISC | aws-lc-rs | normal | all | yes |
| untrusted | 0.9.0 | crates.io | ISC | ring, rustls-webpki | normal | all | yes |
| ureq | 3.6.0 | crates.io | MIT OR Apache-2.0 | paritasd | normal | all | yes |
| ureq-proto | 0.7.2 | crates.io | MIT OR Apache-2.0 | ureq | normal | all | yes |
| url | 2.5.9 | crates.io | MIT OR Apache-2.0 | lettre | normal | all | yes |
| utf8-zero | 0.8.1 | crates.io | MIT OR Apache-2.0 | ureq | normal | all | yes |
| utf8_iter | 1.1.0 | crates.io | Apache-2.0 OR MIT | idna | normal | all | yes |
| utf8parse | 0.2.2 | crates.io | Apache-2.0 OR MIT | anstream, anstyle-parse | normal | all | yes |
| utf_types | 1.0.0 | crates.io | Apache-2.0 OR MIT | utf8_iter | normal | all | yes |
| version_check | 0.9.5 | crates.io | MIT/Apache-2.0 | generic-array | build | all | build |
| wait-timeout | 0.2.1 | crates.io | MIT/Apache-2.0 | rusty-fork | normal | all | no |
| wasi | 0.11.1+wasi-snapshot-preview1 | crates.io | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | getrandom, mio | normal | cfg(target_os = "wasi") | yes |
| wasip2 | 1.0.1+wasi-0.2.4 | crates.io | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | getrandom | normal | cfg(all(target_arch = "wasm32", target_os = "wasi", target_env = "p2")) | yes |
| wasm-bindgen | 0.2.130 | crates.io | MIT OR Apache-2.0 | getrandom, js-sys | normal | all, cfg(all(target_family = "wasm", any(target_os = "unknown", target_os = "none"))) | yes |
| wasm-bindgen-macro | 0.2.130 | crates.io | MIT OR Apache-2.0 | wasm-bindgen | normal | all | yes |
| wasm-bindgen-macro-support | 0.2.130 | crates.io | MIT OR Apache-2.0 | wasm-bindgen-macro | normal | all | yes |
| wasm-bindgen-shared | 0.2.130 | crates.io | MIT OR Apache-2.0 | wasm-bindgen, wasm-bindgen-macro-support | normal | all | yes |
| webpki-roots | 1.0.12 | crates.io | CDLA-Permissive-2.0 | lettre, ureq | normal | all | yes |
| which | 4.4.2 | crates.io | MIT | bindgen | normal | all | build |
| windows-link | 0.101.0 | crates.io | MIT OR Apache-2.0 | windows-sys | normal | all | no |
| windows-link | 0.2.1 | crates.io | MIT OR Apache-2.0 | hostname, libloading, windows-sys | normal | Windows, all, cfg(target_os = "windows") | yes |
| windows-sys | 0.101.0 | crates.io | MIT OR Apache-2.0 | anstyle-query, anstyle-wincon, async-signal, polling, zip | normal | Windows | no |
| windows-sys | 0.52.0 | crates.io | MIT OR Apache-2.0 | ring | normal | cfg(all(all(target_arch = "aarch64", target_endian = "little"), target_os = "windows")) | yes |
| windows-sys | 0.59.0 | crates.io | MIT OR Apache-2.0 | home, rustix | normal | Windows | no |
| windows-sys | 0.61.2 | crates.io | MIT OR Apache-2.0 | async-io, ctrlc, errno, mio, rpassword, rtoolbox, rustix, socket2, tempfile, tokio | normal | Windows | no |
| windows-targets | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-sys | normal | all | yes |
| windows_aarch64_gnullvm | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | aarch64-pc-windows-gnullvm | yes |
| windows_aarch64_msvc | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | cfg(all(target_arch = "aarch64", target_env = "msvc", not(windows_raw_dylib))) | yes |
| windows_i686_gnu | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | cfg(all(target_arch = "x86", target_env = "gnu", not(target_abi = "llvm"), not(windows_raw_dylib))) | yes |
| windows_i686_gnullvm | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | i686-pc-windows-gnullvm | yes |
| windows_i686_msvc | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | cfg(all(target_arch = "x86", target_env = "msvc", not(windows_raw_dylib))) | yes |
| windows_x86_64_gnu | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | cfg(all(target_arch = "x86_64", target_env = "gnu", not(target_abi = "llvm"), not(windows_raw_dylib))) | yes |
| windows_x86_64_gnullvm | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | x86_64-pc-windows-gnullvm | yes |
| windows_x86_64_msvc | 0.52.6 | crates.io | MIT OR Apache-2.0 | windows-targets | normal | cfg(all(any(target_arch = "x86_64", target_arch = "arm64ec"), target_env = "msvc", not(windows_raw_dylib))) | yes |
| wit-bindgen | 0.46.0 | crates.io | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | wasip2 | normal | all | yes |
| writeable | 0.6.4 | crates.io | Unicode-3.0 | icu_locale_core, icu_provider | normal | all | yes |
| x509-parser | 0.18.1 | crates.io | MIT OR Apache-2.0 | paritasd, rcgen | normal | all | yes |
| yasna | 0.5.2 | crates.io | MIT OR Apache-2.0 | rcgen | normal | all | yes |
| yoke | 0.8.4 | crates.io | Unicode-3.0 | icu_collections, icu_provider, zerotrie, zerovec | normal | all | yes |
| yoke-derive | 0.8.4 | crates.io | Unicode-3.0 | yoke | normal | all | yes |
| zerocopy | 0.8.66 | crates.io | BSD-2-Clause OR Apache-2.0 OR MIT | ppv-lite86 | normal | all | no |
| zerocopy-derive | 0.8.66 | crates.io | BSD-2-Clause OR Apache-2.0 OR MIT | zerocopy | normal | cfg(any()) | no |
| zerofrom | 0.1.8 | crates.io | Unicode-3.0 | icu_collections, icu_provider, yoke, zerotrie, zerovec | normal | all | yes |
| zerofrom-derive | 0.1.8 | crates.io | Unicode-3.0 | zerofrom | normal | all | yes |
| zeroize | 1.9.2 | crates.io | Apache-2.0 OR MIT | aws-lc-rs, rustls, rustls-pki-types, zip | normal | all | yes |
| zeroize_derive | 1.5.0 | crates.io | Apache-2.0 OR MIT | zeroize | normal | all | yes |
| zerotrie | 0.2.5 | crates.io | Unicode-3.0 | icu_properties, icu_provider | normal | all | yes |
| zerovec | 0.11.9 | crates.io | Unicode-3.0 | icu_collections, icu_locale_core, icu_normalizer, icu_properties, icu_provider, potential_utf, tinystr | normal | all | yes |
| zerovec-derive | 0.11.7 | crates.io | Unicode-3.0 | zerovec | normal | all | yes |
| zip | 9.10.1 | crates.io | MIT | paritasd | normal | all | yes |
| zlib-rs | 0.6.9 | crates.io | Zlib | flate2 | normal | all | yes |
| zmij | 1.0.23 | crates.io | MIT | serde_json | normal | all | yes |
| zopfli | 0.8.3 | crates.io | Apache-2.0 | zip | normal | all | yes |

### Tree as shipped (x86_64-unknown-linux-gnu)

`(*)` marks a crate whose own dependencies are shown above already.

```text
paritas-cli v0.1.0
|-- clap v4.6.10
|   |-- clap_builder v4.6.10
|   |   |-- anstream v1.0.1
|   |   |   |-- anstyle v1.0.15
|   |   |   |-- anstyle-parse v1.0.1
|   |   |   |   `-- utf8parse v0.2.2
|   |   |   |-- anstyle-query v1.1.6
|   |   |   |-- colorchoice v1.0.6
|   |   |   |-- is_terminal_polyfill v1.70.2
|   |   |   `-- utf8parse v0.2.2
|   |   |-- anstyle v1.0.15
|   |   |-- clap_lex v1.1.2
|   |   `-- strsim v0.11.1
|   `-- clap_derive v4.6.9 (proc-macro)
|       |-- heck v0.5.0
|       |-- proc-macro2 v1.0.107
|       |   `-- unicode-ident v1.0.27
|       |-- quote v1.0.47
|       |   `-- proc-macro2 v1.0.107 (*)
|       `-- syn v3.0.10
|           |-- proc-macro2 v1.0.107 (*)
|           |-- quote v1.0.47 (*)
|           `-- unicode-ident v1.0.27
|-- ctrlc v3.5.4
|   `-- nix v0.32.0
|       |-- bitflags v2.13.2
|       |-- cfg-if v1.0.5
|       `-- libc v0.2.191
|       [build-dependencies]
|       `-- cfg_aliases v0.2.2
|-- libc v0.2.191
|-- paritas-core v0.1.0
|-- paritas-web v0.1.0
|   |-- argon2 v0.5.3
|   |   |-- base64ct v1.8.3
|   |   |-- blake2 v0.10.6
|   |   |   `-- digest v0.10.7
|   |   |       |-- block-buffer v0.10.4
|   |   |       |   `-- generic-array v0.14.7
|   |   |       |       `-- typenum v1.20.1
|   |   |       |       [build-dependencies]
|   |   |       |       `-- version_check v0.9.5
|   |   |       |-- crypto-common v0.1.7
|   |   |       |   |-- generic-array v0.14.7 (*)
|   |   |       |   `-- typenum v1.20.1
|   |   |       `-- subtle v2.6.1
|   |   |-- cpufeatures v0.2.17
|   |   `-- password-hash v0.5.0
|   |       |-- base64ct v1.8.3
|   |       |-- rand_core v0.6.4
|   |       `-- subtle v2.6.1
|   |-- aws-lc-rs v1.20.0
|   |   |-- aws-lc-sys v0.48.0
|   |   |   [build-dependencies]
|   |   |   |-- cc v1.14.0
|   |   |   |   |-- find-msvc-tools v0.1.18
|   |   |   |   |-- jobserver v0.1.35
|   |   |   |   |   `-- getrandom v0.4.4
|   |   |   |   |       `-- cfg-if v1.0.5
|   |   |   |   `-- shlex v2.0.1
|   |   |   |-- cmake v0.1.58
|   |   |   |   `-- cc v1.14.0 (*)
|   |   |   `-- dunce v1.0.5
|   |   |-- untrusted v0.7.1
|   |   `-- zeroize v1.9.2
|   |       `-- zeroize_derive v1.5.0 (proc-macro)
|   |           |-- proc-macro2 v1.0.107 (*)
|   |           |-- quote v1.0.47 (*)
|   |           `-- syn v2.0.119
|   |               |-- proc-macro2 v1.0.107 (*)
|   |               |-- quote v1.0.47 (*)
|   |               `-- unicode-ident v1.0.27
|   |-- bytes v1.12.2
|   |-- getrandom v0.3.4
|   |   |-- cfg-if v1.0.5
|   |   `-- libc v0.2.191
|   |-- http-body-util v0.1.5
|   |   |-- bytes v1.12.2
|   |   |-- futures-core v0.3.34
|   |   |-- http v1.6.0
|   |   |   |-- bytes v1.12.2
|   |   |   `-- itoa v1.0.19
|   |   |-- http-body v1.1.0
|   |   |   |-- bytes v1.12.2
|   |   |   `-- http v1.6.0 (*)
|   |   |-- pin-project-lite v0.2.19
|   |   `-- tokio v1.54.2
|   |       |-- libc v0.2.191
|   |       |-- mio v1.2.6
|   |       |   `-- libc v0.2.191
|   |       |-- pin-project-lite v0.2.19
|   |       |-- socket2 v0.6.7
|   |       |   `-- libc v0.2.191
|   |       `-- tokio-macros v2.7.2 (proc-macro)
|   |           |-- proc-macro2 v1.0.107 (*)
|   |           |-- quote v1.0.47 (*)
|   |           `-- syn v3.0.10 (*)
|   |-- hyper v1.13.1
|   |   |-- atomic-waker v1.1.2
|   |   |-- bytes v1.12.2
|   |   |-- futures-core v0.3.34
|   |   |-- http v1.6.0 (*)
|   |   |-- http-body v1.1.0 (*)
|   |   |-- httparse v1.10.1
|   |   |-- httpdate v1.0.3
|   |   |-- itoa v1.0.19
|   |   |-- pin-project-lite v0.2.19
|   |   |-- smallvec v1.16.6
|   |   `-- tokio v1.54.2 (*)
|   |-- hyper-util v0.1.22
|   |   |-- bytes v1.12.2
|   |   |-- http v1.6.0 (*)
|   |   |-- http-body v1.1.0 (*)
|   |   |-- hyper v1.13.1 (*)
|   |   |-- pin-project-lite v0.2.19
|   |   `-- tokio v1.54.2 (*)
|   |-- paritasd v0.1.0
|   |   |-- aws-lc-rs v1.20.0 (*)
|   |   |-- base64 v0.22.1
|   |   |-- flate2 v1.1.11
|   |   |   |-- crc32fast v1.5.6
|   |   |   |   `-- cfg-if v1.0.5
|   |   |   |-- miniz_oxide v0.9.1
|   |   |   |   |-- adler2 v2.0.1
|   |   |   |   `-- simd-adler32 v0.3.10
|   |   |   `-- zlib-rs v0.6.9
|   |   |-- getrandom v0.3.4 (*)
|   |   |-- io-uring v0.7.17
|   |   |   |-- bitflags v2.13.2
|   |   |   |-- cfg-if v1.0.5
|   |   |   `-- libc v0.2.191
|   |   |-- lettre v0.11.26
|   |   |   |-- base64 v0.23.1
|   |   |   |-- email-encoding v0.4.4
|   |   |   |   |-- base64 v0.23.1
|   |   |   |   `-- memchr v2.8.4
|   |   |   |-- email_address v0.2.10
|   |   |   |-- fastrand v2.5.0
|   |   |   |-- hostname v0.4.2
|   |   |   |   |-- cfg-if v1.0.5
|   |   |   |   `-- libc v0.2.191
|   |   |   |-- httpdate v1.0.3
|   |   |   |-- idna v1.1.0
|   |   |   |   |-- idna_adapter v1.2.1
|   |   |   |   |   |-- icu_normalizer v2.1.1
|   |   |   |   |   |   |-- icu_collections v2.1.1
|   |   |   |   |   |   |   |-- displaydoc v0.2.7 (proc-macro)
|   |   |   |   |   |   |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |   |   |   |-- quote v1.0.47 (*)
|   |   |   |   |   |   |   |   `-- syn v3.0.10 (*)
|   |   |   |   |   |   |   |-- potential_utf v0.1.6
|   |   |   |   |   |   |   |   `-- zerovec v0.11.9
|   |   |   |   |   |   |   |       |-- yoke v0.8.4
|   |   |   |   |   |   |   |       |   |-- stable_deref_trait v1.2.1
|   |   |   |   |   |   |   |       |   |-- yoke-derive v0.8.4 (proc-macro)
|   |   |   |   |   |   |   |       |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |   |   |       |   |   |-- quote v1.0.47 (*)
|   |   |   |   |   |   |   |       |   |   |-- syn v3.0.10 (*)
|   |   |   |   |   |   |   |       |   |   `-- synstructure v0.14.0
|   |   |   |   |   |   |   |       |   |       |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |   |   |       |   |       |-- quote v1.0.47 (*)
|   |   |   |   |   |   |   |       |   |       `-- syn v3.0.10 (*)
|   |   |   |   |   |   |   |       |   `-- zerofrom v0.1.8
|   |   |   |   |   |   |   |       |       `-- zerofrom-derive v0.1.8 (proc-macro)
|   |   |   |   |   |   |   |       |           |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |   |   |       |           |-- quote v1.0.47 (*)
|   |   |   |   |   |   |   |       |           |-- syn v3.0.10 (*)
|   |   |   |   |   |   |   |       |           `-- synstructure v0.14.0 (*)
|   |   |   |   |   |   |   |       |-- zerofrom v0.1.8 (*)
|   |   |   |   |   |   |   |       `-- zerovec-derive v0.11.7 (proc-macro)
|   |   |   |   |   |   |   |           |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |   |   |           |-- quote v1.0.47 (*)
|   |   |   |   |   |   |   |           `-- syn v3.0.10 (*)
|   |   |   |   |   |   |   |-- yoke v0.8.4 (*)
|   |   |   |   |   |   |   |-- zerofrom v0.1.8 (*)
|   |   |   |   |   |   |   `-- zerovec v0.11.9 (*)
|   |   |   |   |   |   |-- icu_normalizer_data v2.1.1
|   |   |   |   |   |   |-- icu_provider v2.1.1
|   |   |   |   |   |   |   |-- displaydoc v0.2.7 (proc-macro) (*)
|   |   |   |   |   |   |   |-- icu_locale_core v2.1.1
|   |   |   |   |   |   |   |   |-- displaydoc v0.2.7 (proc-macro) (*)
|   |   |   |   |   |   |   |   |-- litemap v0.8.3
|   |   |   |   |   |   |   |   |-- tinystr v0.8.5
|   |   |   |   |   |   |   |   |   |-- displaydoc v0.2.7 (proc-macro) (*)
|   |   |   |   |   |   |   |   |   `-- zerovec v0.11.9 (*)
|   |   |   |   |   |   |   |   |-- writeable v0.6.4
|   |   |   |   |   |   |   |   `-- zerovec v0.11.9 (*)
|   |   |   |   |   |   |   |-- writeable v0.6.4
|   |   |   |   |   |   |   |-- yoke v0.8.4 (*)
|   |   |   |   |   |   |   |-- zerofrom v0.1.8 (*)
|   |   |   |   |   |   |   |-- zerotrie v0.2.5
|   |   |   |   |   |   |   |   |-- displaydoc v0.2.7 (proc-macro) (*)
|   |   |   |   |   |   |   |   |-- yoke v0.8.4 (*)
|   |   |   |   |   |   |   |   `-- zerofrom v0.1.8 (*)
|   |   |   |   |   |   |   `-- zerovec v0.11.9 (*)
|   |   |   |   |   |   |-- smallvec v1.16.6
|   |   |   |   |   |   `-- zerovec v0.11.9 (*)
|   |   |   |   |   `-- icu_properties v2.1.2
|   |   |   |   |       |-- icu_collections v2.1.1 (*)
|   |   |   |   |       |-- icu_locale_core v2.1.1 (*)
|   |   |   |   |       |-- icu_properties_data v2.1.2
|   |   |   |   |       |-- icu_provider v2.1.1 (*)
|   |   |   |   |       |-- zerotrie v0.2.5 (*)
|   |   |   |   |       `-- zerovec v0.11.9 (*)
|   |   |   |   |-- smallvec v1.16.6
|   |   |   |   `-- utf8_iter v1.1.0
|   |   |   |       `-- utf_types v1.0.0
|   |   |   |-- mime v0.3.18
|   |   |   |-- nom v8.0.0
|   |   |   |   `-- memchr v2.8.4
|   |   |   |-- percent-encoding v2.3.2
|   |   |   |-- quoted_printable v0.5.2
|   |   |   |-- rustls v0.23.49
|   |   |   |   |-- aws-lc-rs v1.20.0 (*)
|   |   |   |   |-- log v0.4.35
|   |   |   |   |-- once_cell v1.21.4
|   |   |   |   |-- rustls-pki-types v1.16.0
|   |   |   |   |   `-- zeroize v1.9.2 (*)
|   |   |   |   |-- rustls-webpki v0.103.17
|   |   |   |   |   |-- aws-lc-rs v1.20.0 (*)
|   |   |   |   |   |-- rustls-pki-types v1.16.0 (*)
|   |   |   |   |   `-- untrusted v0.9.0
|   |   |   |   |-- subtle v2.6.1
|   |   |   |   `-- zeroize v1.9.2 (*)
|   |   |   |-- socket2 v0.6.7 (*)
|   |   |   |-- url v2.5.9
|   |   |   |   |-- form_urlencoded v1.2.3
|   |   |   |   |   `-- percent-encoding v2.3.2
|   |   |   |   |-- idna v1.1.0 (*)
|   |   |   |   `-- percent-encoding v2.3.2
|   |   |   `-- webpki-roots v1.0.12
|   |   |       `-- rustls-pki-types v1.16.0 (*)
|   |   |-- libc v0.2.191
|   |   |-- libublk v0.4.9
|   |   |   |-- async-lock v3.5.0
|   |   |   |   |-- event-listener v5.4.2
|   |   |   |   |   |-- parking v2.2.1
|   |   |   |   |   `-- pin-project-lite v0.2.19
|   |   |   |   |-- event-listener-strategy v0.5.4
|   |   |   |   |   |-- event-listener v5.4.2 (*)
|   |   |   |   |   `-- pin-project-lite v0.2.19
|   |   |   |   `-- pin-project-lite v0.2.19
|   |   |   |-- bitflags v2.13.2
|   |   |   |-- bitmaps v3.2.1
|   |   |   |-- derive_setters v0.1.9 (proc-macro)
|   |   |   |   |-- darling v0.21.3
|   |   |   |   |   |-- darling_core v0.21.3
|   |   |   |   |   |   |-- fnv v1.0.7
|   |   |   |   |   |   |-- ident_case v1.0.1
|   |   |   |   |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |   |-- quote v1.0.47 (*)
|   |   |   |   |   |   |-- strsim v0.11.1
|   |   |   |   |   |   `-- syn v2.0.119 (*)
|   |   |   |   |   `-- darling_macro v0.21.3 (proc-macro)
|   |   |   |   |       |-- darling_core v0.21.3 (*)
|   |   |   |   |       |-- quote v1.0.47 (*)
|   |   |   |   |       `-- syn v2.0.119 (*)
|   |   |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |-- quote v1.0.47 (*)
|   |   |   |   `-- syn v2.0.119 (*)
|   |   |   |-- futures-timer v3.0.4
|   |   |   |-- io-uring v0.7.17 (*)
|   |   |   |-- libc v0.2.191
|   |   |   |-- libublk-rs-sys v0.1.2
|   |   |   |   |-- libc v0.2.191
|   |   |   |   `-- serde v1.0.230
|   |   |   |       |-- serde_core v1.0.230
|   |   |   |       `-- serde_derive v1.0.230 (proc-macro)
|   |   |   |           |-- proc-macro2 v1.0.107 (*)
|   |   |   |           |-- quote v1.0.47 (*)
|   |   |   |           `-- syn v3.0.10 (*)
|   |   |   |   [build-dependencies]
|   |   |   |   |-- anyhow v1.0.105
|   |   |   |   |-- bindgen v0.69.5
|   |   |   |   |   |-- bitflags v2.13.2
|   |   |   |   |   |-- cexpr v0.6.0
|   |   |   |   |   |   `-- nom v7.1.3
|   |   |   |   |   |       |-- memchr v2.8.4
|   |   |   |   |   |       `-- minimal-lexical v0.2.1
|   |   |   |   |   |-- clang-sys v1.9.1
|   |   |   |   |   |   |-- glob v0.3.4
|   |   |   |   |   |   |-- libc v0.2.191
|   |   |   |   |   |   `-- libloading v0.8.9
|   |   |   |   |   |       `-- windows-link v0.2.1
|   |   |   |   |   |   [build-dependencies]
|   |   |   |   |   |   `-- glob v0.3.4
|   |   |   |   |   |-- itertools v0.12.1
|   |   |   |   |   |   `-- either v1.19.0
|   |   |   |   |   |-- lazy_static v1.5.1
|   |   |   |   |   |-- lazycell v1.3.0
|   |   |   |   |   |-- log v0.4.35
|   |   |   |   |   |-- prettyplease v0.2.37
|   |   |   |   |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |   `-- syn v2.0.119 (*)
|   |   |   |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |-- quote v1.0.47 (*)
|   |   |   |   |   |-- regex v1.13.2
|   |   |   |   |   |   |-- aho-corasick v1.1.5
|   |   |   |   |   |   |   `-- memchr v2.8.4
|   |   |   |   |   |   |-- memchr v2.8.4
|   |   |   |   |   |   |-- regex-automata v0.4.19
|   |   |   |   |   |   |   |-- aho-corasick v1.1.5 (*)
|   |   |   |   |   |   |   |-- memchr v2.8.4
|   |   |   |   |   |   |   `-- regex-syntax v0.8.12
|   |   |   |   |   |   `-- regex-syntax v0.8.12
|   |   |   |   |   |-- rustc-hash v1.1.0
|   |   |   |   |   |-- shlex v1.3.0
|   |   |   |   |   |-- syn v2.0.119 (*)
|   |   |   |   |   `-- which v4.4.2
|   |   |   |   |       |-- either v1.19.0
|   |   |   |   |       |-- home v0.5.11
|   |   |   |   |       |   `-- windows-sys v0.59.0
|   |   |   |   |       |       `-- windows-targets v0.52.6
|   |   |   |   |       |           `-- windows_x86_64_msvc v0.52.6
|   |   |   |   |       |-- once_cell v1.21.4
|   |   |   |   |       `-- rustix v0.38.44
|   |   |   |   |           |-- bitflags v2.13.2
|   |   |   |   |           |-- errno v0.3.15
|   |   |   |   |           |   `-- windows-sys v0.61.2
|   |   |   |   |           |       `-- windows-link v0.2.1
|   |   |   |   |           `-- windows-sys v0.59.0 (*)
|   |   |   |   `-- regex v1.13.2 (*)
|   |   |   |-- log v0.4.35
|   |   |   |-- serde v1.0.230 (*)
|   |   |   |-- serde_json v1.0.157
|   |   |   |   |-- itoa v1.0.19
|   |   |   |   |-- memchr v2.8.4
|   |   |   |   |-- serde_core v1.0.230
|   |   |   |   `-- zmij v1.0.23
|   |   |   |-- slab v0.4.12
|   |   |   |-- smol v2.0.2
|   |   |   |   |-- async-channel v2.5.0
|   |   |   |   |   |-- concurrent-queue v2.5.0
|   |   |   |   |   |   `-- crossbeam-utils v0.8.23
|   |   |   |   |   |-- event-listener-strategy v0.5.4 (*)
|   |   |   |   |   |-- futures-core v0.3.34
|   |   |   |   |   `-- pin-project-lite v0.2.19
|   |   |   |   |-- async-executor v1.14.1
|   |   |   |   |   |-- async-task v4.8.0
|   |   |   |   |   |-- concurrent-queue v2.5.0 (*)
|   |   |   |   |   |-- fastrand v2.5.0
|   |   |   |   |   |-- futures-lite v2.7.0
|   |   |   |   |   |   |-- fastrand v2.5.0
|   |   |   |   |   |   |-- futures-core v0.3.34
|   |   |   |   |   |   |-- futures-io v0.3.34
|   |   |   |   |   |   |-- parking v2.2.1
|   |   |   |   |   |   `-- pin-project-lite v0.2.19
|   |   |   |   |   |-- pin-project-lite v0.2.19
|   |   |   |   |   `-- slab v0.4.12
|   |   |   |   |-- async-fs v2.3.0
|   |   |   |   |   |-- async-lock v3.5.0 (*)
|   |   |   |   |   |-- blocking v1.7.0
|   |   |   |   |   |   |-- async-channel v2.5.0 (*)
|   |   |   |   |   |   |-- async-task v4.8.0
|   |   |   |   |   |   |-- futures-io v0.3.34
|   |   |   |   |   |   |-- futures-lite v2.7.0 (*)
|   |   |   |   |   |   `-- piper v0.2.5
|   |   |   |   |   |       |-- atomic-waker v1.1.2
|   |   |   |   |   |       |-- fastrand v2.5.0
|   |   |   |   |   |       `-- futures-io v0.3.34
|   |   |   |   |   `-- futures-lite v2.7.0 (*)
|   |   |   |   |-- async-io v2.6.0
|   |   |   |   |   |-- cfg-if v1.0.5
|   |   |   |   |   |-- concurrent-queue v2.5.0 (*)
|   |   |   |   |   |-- futures-io v0.3.34
|   |   |   |   |   |-- futures-lite v2.7.0 (*)
|   |   |   |   |   |-- parking v2.2.1
|   |   |   |   |   |-- polling v3.12.0
|   |   |   |   |   |   |-- cfg-if v1.0.5
|   |   |   |   |   |   `-- rustix v1.1.6
|   |   |   |   |   |       |-- bitflags v2.13.2
|   |   |   |   |   |       `-- linux-raw-sys v0.12.1
|   |   |   |   |   |-- rustix v1.1.6 (*)
|   |   |   |   |   `-- slab v0.4.12
|   |   |   |   |   [build-dependencies]
|   |   |   |   |   `-- autocfg v1.5.1
|   |   |   |   |-- async-lock v3.5.0 (*)
|   |   |   |   |-- async-net v2.0.0
|   |   |   |   |   |-- async-io v2.6.0 (*)
|   |   |   |   |   |-- blocking v1.7.0 (*)
|   |   |   |   |   `-- futures-lite v2.7.0 (*)
|   |   |   |   |-- async-process v2.6.0
|   |   |   |   |   |-- async-channel v2.5.0 (*)
|   |   |   |   |   |-- async-io v2.6.0 (*)
|   |   |   |   |   |-- async-lock v3.5.0 (*)
|   |   |   |   |   |-- async-signal v0.2.15
|   |   |   |   |   |   |-- async-io v2.6.0 (*)
|   |   |   |   |   |   |-- cfg-if v1.0.5
|   |   |   |   |   |   |-- futures-core v0.3.34
|   |   |   |   |   |   |-- futures-io v0.3.34
|   |   |   |   |   |   |-- rustix v1.1.6 (*)
|   |   |   |   |   |   `-- signal-hook-registry v1.4.9
|   |   |   |   |   |       |-- errno v0.3.15
|   |   |   |   |   |       |   `-- libc v0.2.191
|   |   |   |   |   |       `-- libc v0.2.191
|   |   |   |   |   |-- async-task v4.8.0
|   |   |   |   |   |-- cfg-if v1.0.5
|   |   |   |   |   |-- event-listener v5.4.2 (*)
|   |   |   |   |   |-- futures-lite v2.7.0 (*)
|   |   |   |   |   `-- rustix v1.1.6 (*)
|   |   |   |   |-- blocking v1.7.0 (*)
|   |   |   |   `-- futures-lite v2.7.0 (*)
|   |   |   `-- thiserror v1.0.69
|   |   |       `-- thiserror-impl v1.0.69 (proc-macro)
|   |   |           |-- proc-macro2 v1.0.107 (*)
|   |   |           |-- quote v1.0.47 (*)
|   |   |           `-- syn v2.0.119 (*)
|   |   |-- paritas-core v0.1.0
|   |   |-- rcgen v0.14.7
|   |   |   |-- aws-lc-rs v1.20.0 (*)
|   |   |   |-- pem v3.0.6
|   |   |   |   `-- base64 v0.22.1
|   |   |   |-- rustls-pki-types v1.16.0 (*)
|   |   |   |-- time v0.3.47
|   |   |   |   |-- deranged v0.5.9
|   |   |   |   |   `-- powerfmt v0.2.1
|   |   |   |   |-- itoa v1.0.19
|   |   |   |   |-- num-conv v0.2.2
|   |   |   |   |-- powerfmt v0.2.1
|   |   |   |   |-- time-core v0.1.8
|   |   |   |   `-- time-macros v0.2.27 (proc-macro)
|   |   |   |       |-- num-conv v0.2.2
|   |   |   |       `-- time-core v0.1.8
|   |   |   `-- yasna v0.5.2
|   |   |       `-- time v0.3.47 (*)
|   |   |-- ring v0.17.14
|   |   |   |-- cfg-if v1.0.5
|   |   |   |-- getrandom v0.2.17
|   |   |   |   |-- cfg-if v1.0.5
|   |   |   |   `-- libc v0.2.191
|   |   |   `-- untrusted v0.9.0
|   |   |   [build-dependencies]
|   |   |   `-- cc v1.14.0 (*)
|   |   |-- serde v1.0.230 (*)
|   |   |-- serde_json v1.0.157 (*)
|   |   |-- ureq v3.6.0
|   |   |   |-- base64 v0.23.1
|   |   |   |-- log v0.4.35
|   |   |   |-- percent-encoding v2.3.2
|   |   |   |-- rustls v0.23.49 (*)
|   |   |   |-- rustls-pki-types v1.16.0 (*)
|   |   |   |-- ureq-proto v0.7.2
|   |   |   |   |-- base64 v0.23.1
|   |   |   |   |-- http v1.6.0 (*)
|   |   |   |   |-- httparse v1.10.1
|   |   |   |   `-- log v0.4.35
|   |   |   |-- utf8-zero v0.8.1
|   |   |   `-- webpki-roots v1.0.12 (*)
|   |   |-- x509-parser v0.18.1
|   |   |   |-- asn1-rs v0.7.2
|   |   |   |   |-- asn1-rs-derive v0.6.0 (proc-macro)
|   |   |   |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |-- quote v1.0.47 (*)
|   |   |   |   |   |-- syn v2.0.119 (*)
|   |   |   |   |   `-- synstructure v0.13.2
|   |   |   |   |       |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |       |-- quote v1.0.47 (*)
|   |   |   |   |       `-- syn v2.0.119 (*)
|   |   |   |   |-- asn1-rs-impl v0.2.0 (proc-macro)
|   |   |   |   |   |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |   |-- quote v1.0.47 (*)
|   |   |   |   |   `-- syn v2.0.119 (*)
|   |   |   |   |-- displaydoc v0.2.7 (proc-macro) (*)
|   |   |   |   |-- nom v7.1.3
|   |   |   |   |   |-- memchr v2.8.4
|   |   |   |   |   `-- minimal-lexical v0.2.1
|   |   |   |   |-- num-traits v0.2.19
|   |   |   |   |   [build-dependencies]
|   |   |   |   |   `-- autocfg v1.5.1
|   |   |   |   |-- rusticata-macros v4.1.0
|   |   |   |   |   `-- nom v7.1.3 (*)
|   |   |   |   |-- thiserror v2.0.21
|   |   |   |   |   `-- thiserror-impl v2.0.21 (proc-macro)
|   |   |   |   |       |-- proc-macro2 v1.0.107 (*)
|   |   |   |   |       |-- quote v1.0.47 (*)
|   |   |   |   |       `-- syn v3.0.10 (*)
|   |   |   |   `-- time v0.3.47 (*)
|   |   |   |-- data-encoding v2.11.1
|   |   |   |-- der-parser v10.0.0
|   |   |   |   |-- asn1-rs v0.7.2 (*)
|   |   |   |   |-- displaydoc v0.2.7 (proc-macro) (*)
|   |   |   |   |-- nom v7.1.3 (*)
|   |   |   |   |-- num-bigint v0.4.8
|   |   |   |   |   |-- num-integer v0.1.47
|   |   |   |   |   |   `-- num-traits v0.2.19 (*)
|   |   |   |   |   `-- num-traits v0.2.19 (*)
|   |   |   |   |-- num-traits v0.2.19 (*)
|   |   |   |   `-- rusticata-macros v4.1.0 (*)
|   |   |   |-- lazy_static v1.5.1
|   |   |   |-- nom v7.1.3 (*)
|   |   |   |-- oid-registry v0.8.1
|   |   |   |   `-- asn1-rs v0.7.2 (*)
|   |   |   |-- rusticata-macros v4.1.0 (*)
|   |   |   |-- thiserror v2.0.21 (*)
|   |   |   `-- time v0.3.47 (*)
|   |   `-- zip v9.10.1
|   |       |-- constant_time_eq v0.6.2
|   |       |   [build-dependencies]
|   |       |   `-- rustversion v1.0.23 (proc-macro)
|   |       |-- crc32fast v1.5.6 (*)
|   |       |-- flate2 v1.1.11 (*)
|   |       |-- getrandom v0.4.4
|   |       |   |-- cfg-if v1.0.5
|   |       |   `-- libc v0.2.191
|   |       |-- indexmap v2.15.0
|   |       |   |-- equivalent v1.0.3
|   |       |   `-- hashbrown v0.17.2
|   |       |-- libc v0.2.191
|   |       |-- memchr v2.8.4
|   |       |-- typed-path v0.13.0
|   |       |-- zeroize v1.9.2 (*)
|   |       `-- zopfli v0.8.3
|   |           |-- bumpalo v3.20.4
|   |           |-- crc32fast v1.5.6 (*)
|   |           |-- log v0.4.35
|   |           `-- simd-adler32 v0.3.10
|   |-- rcgen v0.14.7 (*)
|   |-- rustls v0.23.49 (*)
|   |-- serde_json v1.0.157 (*)
|   |-- tokio v1.54.2 (*)
|   `-- tokio-rustls v0.26.6
|       |-- rustls v0.23.49 (*)
|       `-- tokio v1.54.2 (*)
|-- paritasd v0.1.0 (*)
`-- rpassword v7.5.5
    |-- libc v0.2.191
    `-- rtoolbox v0.0.6
        `-- libc v0.2.191

paritas-core v0.1.0

paritas-web v0.1.0 (*)

paritasd v0.1.0 (*)
```
