# Project documentation

Store design reports, implementation reports, plans, investigation notes, validation records, and architecture decisions created during Codex work in this directory. Follow the documentation conventions in [AGENTS.md](../AGENTS.md).

## Current references

- [Account-update quota clearing and correction](account-update-empty-quota-investigation.md): original and additional logs, synthetic reproduction, bounded same-process revalidation, account isolation, retry wording, tests and remaining live validation.
- [Optional diagnostic logging](diagnostic-logging-implementation-report.md): opt-in loading/stale/refresh and webview evidence, local rotation/privacy limits, summary commands, validation and remaining limitations.

- [GitHub publication and release guide](github-release-guide.md): automated Windows installer/portable draft releases from the `release` branch, plus the earlier manual source-publication procedure.
- [Publication audit](publication-audit.md): tracked-file/history review, privacy findings, release artifacts, and verification limits.
- [Version 0.1.7 release notes](v0.1.7-release-notes.md): Taskbar Strip recovery after Show Desktop and calendar dismissal.
- [Version 0.1.6 release notes](v0.1.6-release-notes.md): Taskbar Strip, two-row tray hover, settings upgrade, and Windows validation.
- [Version 0.1.5 release notes](v0.1.5-release-notes.md): diagnostics, account-notification correction, and compact widget improvements from that release.
- [Version 0.1.3 release notes](v0.1.3-release-notes.md): earlier unreleased draft with compact widget sizing and warning-spacing improvements, carried forward into the current development version.
- [Version 0.1.2 release notes](v0.1.2-release-notes.md): published public preview with widget presets, temporary display edits and shared snapping; local validation is in the appearance report.
- [Version 0.1.1 release notes](v0.1.1-release-notes.md): published defaults update; local Rust checks are recorded in the implementation report.
- [Version 0.1.0 release notes](v0.1.0-release-notes.md): prepared public-preview description and known limitations.
- README screenshots in `assets/screenshots/` show the app's synthetic presentation fixture; they contain example usage data.

- [Proxy, storage and compact periods](proxy-storage-periods-implementation-report.md): proxy settings, EXE/AppData/custom configuration migration and fallback, HUD/Edge period visibility, and validation evidence.

- [Layout polish implementation](layout-polish-implementation-report.md): independent HUD/Edge reset-bar counts, the default `Usage.exe` output name, selected HUD warning gap (+8 px), current Subtle Edge sizing with the revised spacing, compact spacing, Edge docking, optional quota badges, stable Edge/HUD sizes, richer hover details, centered HUD click popups, expandable credit rows, Floating close-to-tray, artwork/native coordination, and validation. The [HUD warning comparison](hud-warning-spacing-comparison.html), [Edge sizing comparison](edge-sizing-comparison.html) and [bottom-gap preview](edge-bottom-gap-preview.html) preserve the selection records.
- [UI/UX design report](codex-widget-design-report.md): canonical design specification.
- [Widget appearance and snapping design](widget-appearance-and-snap-design.md): proposed background transparency, custom element colors, and one configurable snap gap for Floating, Screen Edge, and HUD; includes settings behavior and validation criteria, not implementation evidence.
- [Widget appearance and snapping implementation](widget-appearance-and-snap-implementation-report.md): shared Edge/HUD countdown readability and independent 80–300% scaling with monitor-fit limits, eleven paired themes, independent content-fit dashboard/popup sizing with an 85% cap, an optional shared outer border, currently opaque widget backgrounds with transparency controls hidden, bright quota swatches without added indicator outlines, temporary native display edits, shared snapping, schema migration, and current plus historical native validation evidence and remaining platform checks.
- [Project kickoff prompt and goal](project-kickoff-prompt.md): copyable instructions and completion objective for implementing the complete application in stages.
- The supplied design board, Light/Dark theme showcase, and HUD/Edge reference images are private, local-only design inputs and are not distributed.
- [Implementation and evidence](implementation-report.md): protocol-based CLI compatibility and version diagnostics, phased checklist, core/four modes/reminders/lifecycle, widget click timing/countdowns/content sizing, dependency patch, NSIS install/upgrade checks, stress measurements, compatibility gates, and AC-01–AC-40 status.
- [Implementation handoff](implementation-handoff.md): stopped-session worktree, final checks, artifact provenance, remaining work and resumption instructions.
- [Windows notification investigation](notification-error-investigation.md): confirmed portable delivery gate, historical installed `ToastNotifier.Setting()` failure, framework limits, solution comparison, recommended implementation and validation evidence.
- [Taskbar & system tray display feasibility](taskbar-and-tray-display-feasibility-report.md): Windows 10/11 feasibility investigation comparing official taskbar (`ITaskbarList3`), deprecated/unsupported taskbar hacks, dynamic system tray icons, and recommended phased implementation strategy.
- [Two-line taskbar strip design](taskbar-two-line-display-design.md): original layout proposal and validation checklist. The [two-line preview comparison](taskbar-two-line-preview.html) preserves the layout candidates.
- [Taskbar Strip and tray hover implementation](taskbar-strip-implementation-report.md): implemented Taskbar Strip mode, `SystemUsesLightTheme` taskbar polarity, schema v14 migration, `TaskbarCreated` Explorer recovery, two-row Tray Hover Preview and 127-UTF16-safe native tooltip, validation results, and remaining manual Windows checks.
- [Project overview and development setup](../README.md): requirements, usage, limitations, license, setup and build commands.
- [Environment setup and validation](development-environment-setup.md): historical setup evidence, tested toolchain, presentation fixture, native validation commands, and installer smoke check.
- [Codex protocol reference](../schemas/codex/README.md): versioned schema provenance and regeneration instructions.

Add links here as maintained reports are created. Update an existing topic's report where possible; do not duplicate the canonical design report.
