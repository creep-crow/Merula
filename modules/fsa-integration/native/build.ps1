# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
# DEPRECATED: Legacy Zig build script for FSA native components (unexecuted by CI).
# Use modules/fsa-integration/Build-Integration.ps1 (or tools/Build-Product.ps1)
# to build Merula.exe and run all FSA native C tests with LLVM-MinGW clang.exe.
param([string]$Zig = '', [string]$AppName = 'Merula.exe')
$ErrorActionPreference = 'Stop'
throw 'modules/fsa-integration/native/build.ps1 is a deprecated legacy Zig script and is not executed by CI. Use modules/fsa-integration/Build-Integration.ps1 (or tools/Build-Product.ps1) instead.'
