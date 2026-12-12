# Yandex Music source

SC Desk uses unmodified `yandex-music==3.2.3` through a local stdio process.
Authentication uses the library's documented Device Flow. No changes are made to subscription status, API responses, advertising, or track identities. A returned ID must match the requested ID. Only the documented raw transport is supported.

Tokens remain in application memory unless the user chooses **Запомнить вход на этом ПК**. Remembered tokens use the OS credential store. On Windows, if that store is unavailable, an atomic DPAPI-encrypted file bound to the current Windows user is used instead. Both stores are isolated by SC Desk test profile; logout disables restoration and clears both. They never enter config.json, SQLite, command-line arguments, logs, or the web UI. Media addresses are resolved afresh and never persisted.

The runtime is packaged with the desktop application. Prepare it with `scripts/prepare-yandex-runtime.ps1`; CPython and package licenses are included. No third-party mod files or profiles are used.
