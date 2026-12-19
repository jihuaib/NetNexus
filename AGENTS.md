# Repository Guidelines

## Project Structure & Module Organization

NetNexus is a Vue 3 network toolkit. Rust powers the desktop-first Tauri application and the headless server.
Keep the existing Electron application usable during the gradual migration.

## Refactoring constraints

- Reuse the existing Vue main window, navigation, tabs, monitor layout and `electron/splash.html` startup screen.
  Keep a single source for each across Electron, Tauri and browser mode where applicable. Do not create a second
  shell, splash screen or visual redesign for the migration. Adapt data, routes and platform capabilities instead.
- Freeze existing CI cases during refactoring. Keep test paths, contents, fixtures, snapshots, expected values,
  timeouts, test discovery and coverage intact. This includes `test/`, Rust test files and inline test modules,
  the desktop smoke test, scripts such as `scripts/test-rust-ui.js`, npm test commands and CI workflows.
  Never skip, weaken, replace or special-case a test to get a pass. Fix production code when a regression occurs.
  Verify the protected files and inline tests against the pre-refactor commit and run the original checks.
- Preserve existing commands, public interfaces, Vue routes, API payloads, permissions and behavior throughout
  a directory refactor. Maintain the Electron entry points and preload contracts for unmigrated features.
  Keep Rust data separate. The Rust version does not target Win7 or require migration of Electron data or credentials.
- Tauri 2 is the primary product. Keep offline startup, in-process Axum on a random loopback port, single instance,
  independent monitor windows, tray, file dialogs, signed update checks and graceful shutdown. Opening or closing a
  monitor must leave protocol ownership with the service. Keep desktop-only dependencies in `rust/apps/desktop/`.
- `rust/apps/server/` must build and run on headless Linux without Tauri, GTK, WebKit, a display or a Node runtime.
  Both programs embed the same Vue build and use the same service implementation, with independent state per instance.
  Preserve loopback management, per-window one-use desktop grants, server access codes, Host/Origin validation,
  session scopes, bounded subscriptions, reconnect snapshots, configuration revisions and listener cleanup.
- Use same-origin `/api/v2` HTTP and WebSocket for migrated business features. Keep transport, protocol APIs,
  platform behavior and views separate. Do not add a parallel Tauri invoke API, custom business IPC or a required
  sidecar. Confine legacy Electron calls to the compatibility boundary.
- Keep Rust application lifecycle and protocol orchestration independent of HTTP and the GUI. Separate request
  handling, access control, persistence, protocol runtimes and wire codecs. Add concrete modules as features land.
  Share a single implementation for native desktop actions and the equivalent HTTP operations.
- BGP and BMP must reuse one BGP wire codec and typed protocol models. Keep BGP headers, OPEN/UPDATE attributes,
  capabilities, address families, NLRI, AS paths, withdrawals and Add-Path semantics in shared BGP code as they
  are implemented. Pass negotiated context explicitly. BMP handles its own framing, peer metadata and TLVs, then
  delegates embedded BGP messages to that codec. Native BGP sessions and packet tools use the same implementation.
  Keep BGP session state, BMP collection and route storage separate. Neither runtime depends on the other.
  Codecs have no GUI, HTTP, socket or database dependencies. Preserve the current sample's supported wire subset.

## Directory guide

- `src/`: renderer views, components, router, Vuex store, and UI assets.
- `rust/apps/` contains the Tauri and headless executables. Both call `netnexus_api::init_process_host()`
  before starting their app runtime. Keep the public service entry point and existing tests in `rust/crates/api/`.
- `rust/main-process/` owns management HTTP and WebSocket, service state, grants and external access. Put child
  registration and cleanup in `src/process/`, and protocol-specific start, stop and query behavior in `src/clients/`.
- `rust/sub-process/` dispatches one protocol per child. Keep its dependencies independent of the main process
  and desktop. BGP and BMP start on explicit service start and exit on stop. Keep BMP parser and writer threads
  inside the BMP child. The host only manages configuration and file metadata or cleanup while routing is stopped.
- `rust/shared/` holds process contracts, inherited HTTP/2 transport, shared HTTP resources, routing control
  and security types. `rust/crates/` retains reusable protocol libraries and benchmark-sensitive source paths.
- `rust/crates/bgp/` owns BGP sessions, route groups and MRT. `rust/crates/bmp/` owns BMP collection, SQLite
  snapshots and route analysis. Put shared wire types under `rust/crates/codec/` and Linux socket authentication
  under `rust/crates/tcp-auth/`. Keep credentials out of protocol config, responses and events.
- `src/router/routing.js` contains the common routing workspaces. `src/api/` owns the protocol clients and
  `src/platform/routing.js` adapts them to the original views without depending on Electron.
- `electron/`: main process, preload APIs, application controllers, protocol workers, parsers, and utilities.
- `shared/`: protocol definitions shared across processes.
- `test/ci/`, `test/e2e/`, `test/integration/`: regression scripts, Playwright tests, and GoBGP interoperability tests.
- `scripts/`: native builds, packaging, mocks, and benchmarks; `resources/`: bundled native runtimes.
- `docs/`: VitePress documentation and screenshots; `electron/assets/`: packaging assets. Generated builds go to `dist/` and `release/`.

## Build, Test, and Development Commands

Use Node.js `16.20.2`, matching application CI. Preserve the documented Electron 22 compatibility policy in `docs/DEVELOPMENT.md`.

- `npm ci`: install locked dependencies and rebuild native runtimes; requires Python and a C/C++ toolchain, plus CMake for libyang.
- `npm run dev`: start Vite and Electron, checking native helpers first.
- `npm run build`: build renderer production assets.
- `npm run lint`: check JavaScript and Vue files in `src/` and `electron/`.
- `npm run dist:linux:x64`: build a `.deb` on a native Ubuntu x64 host; use the arm64 variant on arm64.
- `npm run docs:build`: build documentation using its isolated dependencies and runtime.
- `npm run dev:desktop` and `npm run dev:server` start the Rust applications. Keep automatic Cargo lookup via
  `scripts/run-rust.js`. Use `npm run build:desktop` or `npm run build:server` to package them.
- `npm run test:rust`, `npm run test:rust-ui` and `npm run test:desktop` exercise the headless libraries, real browser
  and native application. Build the UI before running Cargo directly. Use Rust stable, rustfmt and Clippy.

## Coding Style & Naming Conventions

Follow `.editorconfig`, `.prettierrc`, and `.eslintrc.js`: four spaces, LF, 120-column formatting, semicolons, single quotes, and no trailing commas. Use ES modules in `src/`, CommonJS in `electron/`, and Vue Composition API. Name Vue components in PascalCase and JavaScript modules/functions in camelCase. Format changed files with `npx prettier --write <paths>`; `npm run format` formats the entire repository.

## Testing Guidelines

`npm test` runs standalone assertion scripts through Electron, including utility-process tests. Name regressions `test/ci/<feature_name>.js`. Playwright specs use `test/e2e/<feature-name>.spec.js`; run `npm run test:e2e` for packaged Electron or `npm run test:e2e:browser` for browser mode. `npm run test:interop:bgp` runs BGP/BMP interoperability scripts with Go 1.25+ and Playwright Chromium. No numeric coverage threshold is configured; cover changed behavior and relevant failure paths.

## Commit & Pull Request Guidelines

Follow the predominant history convention: `type(scope): subject`, such as `fix(bmp): refresh committed routes`; scope is optional. Use `.github/PULL_REQUEST_TEMPLATE.md`: describe behavior changes, reference issues, report validation and OS/Node/Electron versions, update affected documentation, and attach screenshots for UI changes. Keep commits focused and preserve unrelated working-tree changes.
