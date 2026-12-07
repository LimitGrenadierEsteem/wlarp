# ScriptHookVI integration (wlarp)

Windows x64, ScriptHookVI 0.4.15, C ABI 1. Build the companion DLL from the sibling ScriptHookVI project and place it beside the engine executable:

```
target/release/
  larp.exe
  ScriptHookVI.dll
```

Scripts remain in the selected game executable's directory, under `scripts/`.
The bridge is opt-in: set `LARP_SCRIPT_HOOK=1` before running larp (or pass it
from the launcher as an engine environment setting). An optional absolute
`LARP_SCRIPT_HOOK_DLL` overrides the default DLL path. Use trusted native
modules only: native ASI plugins are not sandboxed.

The bridge configures the selected guest executable and a copy of its initial
PE/import-binding report, validates ABI 1, and initializes lazily at the first
verified in-game update callback, on the title update thread. It uses
monotonic elapsed time for Tick and does not call scripts from a GPU or
submission thread. Unknown title builds, missing DLLs and rejected ABIs do not
enable the bridge. The library is kept mapped until process exit once accepted.
Shutdown is requested at the next owner-thread game update after the existing
title termination sequence starts; immediate process termination or a stopped
update thread can prevent that callback. No teardown is attempted in DllMain
or on a foreign thread.

This bridge does not implement the input snapshot producer, ORIGIN callback
feature, private Entity/Player/World/Script VM interfaces, or game-native
events. It does not advertise these features in the integration report.
Guest gameplay compatibility must be established with a real run.

## Build the DLL

From the sibling ScriptHookVI source directory, configure a Windows x64
MSVC CMake build with nlohmann_json 3.11+ available through CMAKE_PREFIX_PATH.
Build target SunwardScriptHook, configuration Release; copy ScriptHookVI.dll
beside the final larp.exe. Preserve the source and DLL's license notices
when distributing. The source trees and engine archives are separate.

## WLARP 0.1.4 native monitor adapter

Registers optional monitor control and display callbacks before initialization. Basic maps to the native compact panel; standard and detailed both map to the existing expanded panel. Left/right map to top-left/top-right. F9 and native settings remain the WLARP controls; the ASI's separate F1 animation is not implemented by this adapter. Shutdown restores the prior native overlay size and corner. Native gameplay APIs and input production remain unimplemented.
