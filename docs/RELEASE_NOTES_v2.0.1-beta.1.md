## v2.0.1-beta.1 — NuzlockeOverlayRUST (edición optimizada en Rust + Tauri 2)

Copia optimizada de Nuzlocke Overlay con el backend reescrito en **Rust** y empaquetado con **Tauri 2** (WebView2) en lugar de Electron. Reutiliza la misma UI HTML/CSS/JS (`app/`), el mismo overlay para OBS (`public/`) y el mismo sidecar de PKHeX (.NET 8). La app Electron sigue disponible y coexiste con esta.

### Nuevas funciones
- **Edición Rust + Tauri 2 (`NuzlockeOverlayRUST`)**: navegador de overlay HTTP + SSE (axum), parser nativo Gen 1–9, motor de sprites, watcher de saves y sidecar PKHeX .NET 8, con los mismos 53 comandos que la app Electron.
- **Gran ahorro de recursos**: en bandeja pasa de 365,5 MB / 222,2 MB privada / 20,38 % CPU (4 procesos) a 36,9 MB / 13,9 MB privada / 0 % CPU (1 proceso). Con la ventana abierta, 358,6 MB WS / 121,4 MB privada / 0,01 % CPU.
- **Watcher por eventos del sistema** (`ReadDirectoryChangesW`) en lugar de polling: CPU en reposo 0 %.
- **Dedupe por hash SHA-256 del save**: si el contenido no cambia no se parsea ni se lanza `dotnet` ni se envía SSE.
- **Índice perezoso de sprites**: solo se leen las carpetas necesarias, una vez; resolución cacheada y solo para los 6 Pokémon del equipo. El overlay solo reasigna `img.src` cuando cambia la URL.
- **Ventana liberada al cerrar a bandeja**: se destruye la WebView2 (el estado vive en Rust) y se recrea al abrir; 0 % GPU en bandeja y UI con render por software.
- **Instalador NSIS propio** `NuzlockeOverlayRUST` con detección/descarga de .NET 8, accesos directos en Escritorio y Menú Inicio, y desinstalador.
- Comparte proyectos, settings y sprites con la versión Electron en `%APPDATA%\nuzlocke-overlay`.

### Correcciones
- Eliminado el polling de chokidar que consumía ~80 % de un núcleo en reposo (y ~3 núcleos en Electron).
- Eliminado el falso error `TIMEOUT - killing dotnet process` de PKHeX: ahora el timeout de 30 s solo actúa si el proceso no termina.
- Eliminados los logs DEBUG por sprite y la escritura síncrona de dos archivos por línea de log.
- Evitadas recargas y re-decodificaciones de sprites en OBS cuando el equipo no cambia (diff de equipo + caché inmutable de sprites).
- El cambio de estilo y el checkbox "Rellenar huecos" se aplican al instante y el estilo ya no revierte en el siguiente parseo.
- Sustituidos los diálogos nativos `confirm()`/`alert()` de la webview por modales de la app para evitar un bucle de CPU en WebView2.

### 📊 Comparativa de uso de recursos (medido)

Escenario idéntico en ambos casos: Windows 11, 16 hilos lógicos, tus 6 proyectos reales, tus sprites (2,19 GB, 78.746 archivos) y tus saves reales. Scripts de medición incluidos en el repo (`scripts/measure-rust-real.ps1`, `scripts/measure-electron-real.ps1`, `scripts/measure-resources.ps1`).

| Escenario | Electron v1.1.2-beta.1 | Rust + Tauri 2 (v2.0.1-beta.1) | Mejora |
|---|---|---|---|
| **En bandeja (ventana cerrada)** | 4 procesos · 365,5 MB WS · 222,2 MB privada · **CPU 20,38 %** (~3 núcleos) | **1 proceso · 36,9 MB WS · 13,9 MB privada · CPU 0 %** | **~10× menos RAM** (privada ~16×) y **~0 CPU** |
| **Ventana abierta, estable** | 4 procesos · 378,3 MB WS · 234,4 MB privada · CPU 18,36 % | 7 procesos · 358,6 MB WS · 121,4 MB privada · CPU 0,01 % | ~2× menos RAM privada y ~0 CPU (resto es WebView2) |
| **Arranque (parseo de 6 proyectos: 5 PKHeX + 1 nativo)** | 4 procesos · 361,0 MB WS · 216,2 MB privada · CPU 18,97 % (30,36 s CPU / 10 s) | 7 procesos · 358,4 MB WS · 121,3 MB privada · CPU 0,21 % (0,34 s CPU / 10 s) | ~90× menos CPU de arranque |
| **GPU de la app** | proceso GPU activo | **0 %** en bandeja; UI con render por software (`--disable-gpu`) | — |
| **Ejecutable principal** | 176,8 MB | **12,9 MB** | ~14× menor |
| **Instalado / instalador** | 290,9 MB / ~85 MB | **~33 MB / 5,47 MiB** (incluye DLL de PKHeX) | ~16× menor el instalador |

El overlay dentro de OBS sigue renderizándose en OBS (Browser Source/CEF): su GPU/CPU depende de OBS y de si el estilo usa GIF animados. Por nuestra parte el overlay solo reasigna `img.src` cuando la URL cambia y `/sprites` se sirve con `Cache-Control: immutable`.

### ⚙️ Qué se ha optimizado
- **Watcher basado en eventos** (`notify` / `ReadDirectoryChangesW`) en vez de polling de chokidar (1000 ms por proyecto). El polling de chokidar sobre estas carpetas consumía ~80 % de un núcleo en un Node limpio (y más dentro de Electron).
- **Dedupe por hash SHA-256** del save: si el contenido no cambió no se lanza `dotnet`, no se resuelven sprites y no se envía SSE.
- **Índice perezoso de sprites**: listado de directorios y resolución `(estilo, especie, forma, shiny, género)` cacheados en memoria. Solo se leen las carpetas necesarias, una vez. `resolveSprite` pasa de ~17 ms por sprite a microsegundos.
- **Sin escaneo inicial de los 83 estilos** (2,19 GB / 78.746 archivos): se hace bajo demanda.
- **Diff de equipo**: solo se emite SSE / evento al renderer si el equipo resuelto cambia (evita recargas de imágenes en OBS).
- **Overlay**: `overlay.js` solo asigna `img.src` cuando cambia la URL (`setSpriteSrc`).
- **Backend que solo sirve las 6 imágenes necesarias**: nunca lee ni decodifica sprites; OBS decodifica únicamente los 6 sprites visibles del estilo seleccionado.
- **Ventana destruida al ocultarse en bandeja** (el estado vive en Rust) → se liberan los procesos `msedgewebview2`. En Electron `mainWindow.hide()` mantenía el renderer vivo. Se recrea al volver a abrir.
- **WebView2 con `--disable-gpu`**: render por software para la UI de configuración (memoria privada de ~229 MB → ~115 MB con ventana abierta, 0 % GPU).
- **Logs sin spam**: sin logs DEBUG por sprite; escritura bufferizada.
- **PKHeX**: ruta de `dotnet` resuelta y cacheada una sola vez, DLLs copiadas una sola vez, timeout real de 30 s con `kill_on_drop` (corrige el falso `TIMEOUT - killing dotnet process` de la versión Electron).
- **Equipo persistido en caché** (`userData/cache/team-<id>.json`): el overlay muestra el último equipo inmediatamente al arrancar.
- **Datos generados desde los módulos JS** (`scripts/gen-rust-data.js`) para garantizar paridad exacta.

### 🦀 Arquitectura Rust (`src-tauri/`)
- Núcleo: parser nativo Gen 1–9 (`save_parser.rs`), descifrado SwishCrypto (`swish_crypto.rs`), detección (`detect_save.rs`), motor de sprites (`sprites.rs`), watcher (`watcher.rs`), servidor overlay HTTP + SSE con axum (`server.rs`), sidecar PKHeX (`pkhex.rs`), proyectos/presets/config/settings (`store.rs`), logs (`logger.rs`), descargas de packs (`downloads.rs`), fakemon (`fakemon.rs`), estado (`state.rs`) y 53 comandos Tauri (`commands.rs`) equivalentes a los 53 handlers `ipcMain` de Electron.
- UI: `app/index.html` + `app/ipc-tauri.js` (shim `window.api` → Tauri, 56 métodos), `app/settings.html` adaptado.
- Instalador NSIS con hook de .NET 8 (mismo flujo que Electron).
- Documentación completa: `docs/RUST_PORT.md`.

### ✅ Verificación
- `cargo test` / `npm run test:rust`: **4 tests OK**.
- Paridad de sprites con la implementación JS: **1660/1660** casos idénticos (83 estilos × 15 especies + variantes de forma/shiny/género).
- Paridad de detección + parser nativo: **6/6** saves reales idénticos (Emerald, Moon/Citra, RFENAME, Citra OR, Radical Red, Blanco .dsv).
- Tests de integración del motor: servidor overlay, SSE, caché inmutable, rechazo de path traversal, watcher Radical Red, cambio de estilo sin revertir, placeholder inmediato, dedupe por hash y modo manual.
- UI WebView2 verificada vía CDP: 56 métodos de `window.api`, 6 proyectos, 83 estilos, 35 juegos, equipo con sprite, toggle de placeholders 4→6 y cambio de estilo al instante.
- Instalador NSIS verificado con instalación silenciosa, arranque con tus datos reales (6/6 proyectos) y desinstalación limpia.

### 📦 Instalación
- **Instalador recomendado**: `NuzlockeOverlayRUST-Setup-2.0.1-beta.1.exe` (5,47 MiB). Instala en `%LOCALAPPDATA%\NuzlockeOverlayRUST`, crea accesos directos `NuzlockeOverlayRUST` en Escritorio y Menú Inicio, y entrada de desinstalación propia.
- **Portable**: `NuzlockeOverlay-Rust-2.0.1-beta.1.exe` (12,9 MB).
- Comparte datos con la app Electron en `%APPDATA%\nuzlocke-overlay` (proyectos, settings, sprites) con el mismo formato.
- Si arrancas Electron y RUST a la vez, la segunda usará el puerto 19877 (se actualiza en `config.json`); lo normal es usar una u otra.
- Requisitos: Windows 10/11 x64, WebView2 (incluido en Windows 10/11 actuales), .NET 8.0 Desktop Runtime para PKHeX (el instalador lo detecta/descarga).
- Overlay en OBS: `http://127.0.0.1:19876/overlay/<idProyecto>`.

### 🧪 Commits incluidos
- `6e3859a` — feat: Rust + Tauri 2 optimized core (same UI and overlay)
- `80f0ff5` — build: add Rust/Tauri portable executable to project root
- `84cbccf` — build: rename Tauri bundle product to NuzlockeOverlayRUST

---

## v1.1.2-beta.1 — Changelog completo (versión Electron previa)

### 🎨 Estilos de sprites
- **Cambio de estilo ahora se propaga al overlay en tiempo real**: al cambiar el estilo de sprites, se re-resuelven los sprites del equipo cacheado y se envía por SSE al overlay. Antes el overlay seguía mostrando los sprites del estilo anterior hasta que el save cambiaba.
- El equipo en la app también se refresca automáticamente tras cambiar el estilo (modo auto), incluyendo el canvas de previsualización.
- El renderer recibe notificación `team-updated` al cambiar estilo → la UI se actualiza al instante.
- **Fix: el estilo ya no revierte al anterior** (`5c37fc2`): `doParse` usaba las variables clausura del estilo capturadas al iniciar el watcher, así que el siguiente parseo (cada pocos segundos durante el gameplay) re-resolvía los sprites con el estilo viejo y lo sobreescribía. Ahora cada parseo lee el estilo actualizado de la config del watcher.

### 🧩 Rellenar huecos (placeholder)
- **El checkbox "Rellenar slots vacíos" aplica al instante en modo auto** (`5c37fc2`): antes solo se guardaba la config para el próximo parseo, así que no pasaba nada hasta que el save cambiaba. Ahora se re-aplica sobre el equipo cacheado, se rellena/quita el placeholder al momento y se envía SSE + `team-updated` → overlay y app se actualizan inmediatamente.

### 🎮 Detección de equipo en saves
- **Radical Red / CFRU corregido (2 bugs)**:
  - CFRU almacena party data **sin shuffle de Gen 3**; el parser aplicaba unshuffle y corrompía los IDs de especie. Ahora lee la especie directamente del bloque Growth cuando checksum = 0.
  - Radical Red usa **numeración de especies custom** (CFRU), no el dex nacional. Ej: RR ID 764 = Froakie (no Comfey). Añadido `src/rr-species-map.js` con las **1375 especies** RR → dex nacional.
  - **Verificado 6/6**: Froakie, Zigzagoon, Patrat, Binacle, Snubbull, Morelull + nicknames correctos (Sr.Tapia, XiXo, Pablo, Andreu, SuperP, Caza).
- **Nicknames Gen 3**: charmap corregido (0xBB–0xD4 = A–Z, 0xD5–0xEE = a–z, 0xA1–0xAA = 0–9). Antes salían caracteres rotos en saves Gen 3.
- Fix de detección de parser al cambiar de juego (`c17f2e8`).
- Fangames van directo al parser nativo (PKHeX no soporta especies custom) (`434a55d`).
- `fangame: true` añadido a Radical Red en GAMES (`main.js`).

### ⚡ Rendimiento durante streaming
- **Causa raíz del alto CPU corregida**: `update-project` IPC reiniciaba el watcher de chokidar en **cada llamada** (cada 2–4 s). Ahora solo se reinicia si cambian `savePath`, `game.version` o `inputMode`.
- `workingParsers` se preserva al reiniciar el watcher → no se pierde el parser que funcionaba.
- Reintento automático (hasta 2× con 2 s de delay) cuando el parseo devuelve equipo vacío (escrituras a medias del emulador).
- Polling interval 300 → 1000 ms; debounce 500 → 1000 ms.
- Logging de debug mejorado para fangames (posición de snapshot, tamaño, intentos).

### 🔒 Robustez de lectura de saves
- **Snapshot copy**: se copia el `.sav` a un temporal antes de parsear, evitando corrupción por escrituras byte-a-byte del emulador mientras se lee (`d246992`).
- Detección de sector Gen 3 con validación de magic `0x08012025`, sector ID y save counter.
- Fallback: si el parser almacenado falla, se mantiene el último equipo válido en lugar de vaciarlo.

### 🛠️ Infraestructura
- Logs estructurados en `logs/nuzlocke-YYYY-MM-DD.log` (Logger.info/warn/error).
- Debug log de archivo en `%APPDATA%/nuzlocke-overlay/debug.log` (dbgWrite).
- NSIS installer con descarga de .NET via `curl` (Windows 10+) y fallback `NSISdl`.
- Comparación de versiones ignora sufijos pre-release (`parseVer`).
- Repo GitHub: `pokejgameryt-ship-it/nuzlocke-overlay`.

### 📦 Instalador
- `NuzlockeOverlay-Setup-1.1.2-beta.1.exe` (~85 MB).
- Todos los betas anteriores coexisten sin pisarse.

### 🧪 Commits incluidos
- `c17f2e8` — fix de detección de parser
- `434a55d` — lógica de parser simplificada + fangame flag
- `d246992` — snapshot copy para evitar corrupción a medias
- `5420a33` — reduce CPU durante streaming + fix detección RR (inicial)
- `315d469` — fix: Radical Red CFRU team 6/6 (skip shuffle)
- `2b26f01` — fix: mapping de especies RR + charmap nicknames Gen 3
- `39593a5` — fix: propagar cambio de estilo al overlay en tiempo real
- `eecde56` — fix: estilo actualiza UI de la app + notifica renderer
- `5c37fc2` — fix: placeholder aplica al instante + estilo ya no revierte en parseos
