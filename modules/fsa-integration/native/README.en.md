# Merula desktop source
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

Build the Win32 tray with [Build-Integration.ps1](../Build-Integration.ps1). The product build stages Merula.exe under build/fsa-integration/bin and generates merula.ini in its parent directory. See the [build instructions](../../../docs/build.md).

The [example rules](merula.example.ini) are disabled by default. Restart the tray after changing the language. Keep machine-specific settings and endpoint profiles out of source archives. See the [icon policy](assets/README.md).
