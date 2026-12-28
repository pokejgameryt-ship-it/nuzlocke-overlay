# Nuzlocke Overlay — Rust + Tauri 2 (edición optimizada)

Copia optimizada de Nuzlocke Overlay con el mismo comportamiento y la misma UI
HTML/CSS/JS, pero con el backend reescrito en **Rust** y empaquetado con **Tauri 2**
(WebView2) en lugar de Electron. La app Electron original se mantiene intacta y
sigue funcionando en paralelo.

## Qué se reutiliza y qué se portó

| Pieza | Estado |
|---|---|
| `app/index.html`, `app/app.js`, `app/i18n.js`, `app/app.css` | Reutilizados tal cual (la UI solo habla con `window.api`) |
| `app/ipc-tauri.js` | **Nuevo**: adaptador `window.api` sobre `__TAURI__.core.invoke` / `event.listen` (56 métodos) |
| `app/settings.html` | Copia de `settings.html` adaptada a Tauri (ventana de ajustes) |
| `public/overlay.html`, `public/css/overlay.css`, `public/js/overlay.js` | Reutilizados; `overlay.js` solo asigna `img.src` cuando la URL cambia |
| `src-tauri/src/*` | **Nuevo núcleo Rust**: port 1:1 de `main.js`, `src/*.js` |
| `resources/pkhex/*` | Sin cambios: `PkHexReader.dll` + `PKHeX.Core.dll` como sidecar .NET |

## Estructura del núcleo Rust (`src-tauri/`)

| Archivo | Responsabilidad | Origen JS |
|---|---|---|
| `src/lib.rs` | Arranque Tauri 2, bandeja, single-instance, ventana principal | `main.js` |
| `src/main.rs` | Entrada del ejecutable | — |
| `src/state.rs` | Estado compartido de la app | — |
| `src/commands.rs` | 53 comandos Tauri equivalentes a los 53 `ipcMain` handlers | `main.js` |
| `src/server.rs` | Servidor overlay HTTP + SSE (axum), puerto 19876 con reintento | `main.js` (`startOverlayServer`) |
| `src/watcher.rs` | Vigilancia de saves y pipeline de parseo | `src/file-watcher.js` |
| `src/save_parser.rs` | Parser nativo Gen 1–9 | `src/save-parser.js` |
| `src/swish_crypto.rs` | Descifrado Sw/Sh, PLA, Z-A | `src/swish-crypto.js` |
| `src/detect_save.rs` | Detección automática del tipo de save | `src/detect-save.js` |
| `src/pkhex.rs` | Sidecar `dotnet PkHexReader.dll` | `src/pkhex-reader.js` |
| `src/sprites.rs` | Escaneo y resolución de sprites (con índice en memoria) | `src/sprite-scanner.js` |
| `src/store.rs` | Proyectos, presets, config y settings JSON | `src/*-manager.js`, `main.js` |
| `src/downloads.rs` | Descarga de packs de sprites (ZIP) | `main.js` (`download-recursos`) |
| `src/fakemon.rs` | Metadatos de Fakemon | `main.js` |
| `src/logger.rs` | Logs `.log` + `.jsonl` con el mismo formato | `src/logger.js` |
| `src/sse.rs` | Hub SSE por proyecto | `sseClients` en `main.js` |
| `src/team.rs` | Resolución de equipo manual y placeholders | `main.js` (`/api/team`, `set-manual-team`) |
| `src/windows.rs` | Ventana principal y de ajustes | `main.js` |
| `src/gen/*` | Datos generados desde los módulos JS (ver más abajo) | `pokemon-data.js`, `species-list.js`, `rr-species-map.js`, tablas de `save-parser.js` |

### Datos generados
`scripts/gen-rust-data.js` (ejecutado con `npm run gen:rust-data`) genera desde los
módulos JS existentes, para garantizar paridad exacta:

- `src/gen/pokemon_data.rs` — 1025 nombres (`getPokemonName`)
- `src/gen/species_list.json` — 1170 entradas (`src/species-list.js`)
- `src/gen/rr_species_map.rs` — 1375 mapeos Radical Red → dex nacional
- `src/gen/form_suffix_map.rs` — 147 formas (`FORM_SUFFIX_MAP`)
- `src/gen/gen1_species_map.rs` — tabla interna Gen 1 → nacional
- `src/gen/gen3_block_positions.rs`, `pk4_shuffle_positions.rs`, `pk5_shuffle_orders.rs`, `bdsp_block_position.rs`
- `src/gen/gen4_char_table.rs` — tabla de caracteres Gen 4
- `src/gen/regional_forms.rs` — formas regionales Gen 8+

## Optimizaciones de recursos implementadas

1. **Sin polling de chokidar**: `src/watcher.rs` usa el crate `notify`
   (`ReadDirectoryChangesW` en Windows) en vez de `usePolling: true, interval: 1000`.
   El polling de chokidar sobre tus 6 carpetas medía ~80 % de un núcleo en Node
   (y mucho más en Electron).
2. **Dedupe por hash SHA-256**: si el contenido del save no cambió, no se parsea,
   no se lanza `dotnet`, no se resuelven sprites y no se envía SSE.
3. **Índice perezoso de sprites**: `resolveSprite` cachea el listado de cada
   directorio (`HashMap<PathBuf, HashMap<lowercase, nombre real>>`) y la resolución
   por `(estilo, especie, forma, shiny, género)`. Solo se listan las carpetas
   necesarias, una vez. También se cachean las entradas de directorio.
4. **Sin reescaneo de los 83 estilos al arrancar**: el listado de estilos se
   construye bajo demanda y se cachea.
5. **Diff de equipo**: solo se emite SSE / evento al renderer si el equipo resuelto
   cambia (evita recargas de imágenes en OBS).
6. **Overlay**: `public/js/overlay.js` solo reasigna `img.src` si la URL cambió
   (`setSpriteSrc`), y `/sprites` se sirve con `Cache-Control: immutable`.
7. **Sin re-decodificar sprites innecesarios**: el backend nunca lee bytes de
   imágenes; solo resuelve rutas. OBS decodifica únicamente los 6 sprites visibles.
8. **Ventana destruida al ocultar en bandeja**: con `backgroundMode` la ventana
   WebView2 se destruye (el estado vive en Rust), liberando los procesos
   `msedgewebview2`; se recrea al volver a abrir. En Electron `mainWindow.hide()`
   mantenía el renderer vivo.
9. **WebView2 con `--disable-gpu`**: render por software para la UI de configuración
   (memoria privada de ~229 MB → ~115 MB con ventana abierta, 0 % GPU).
10. **Logs sin spam**: sin logs DEBUG por sprite; escritura bufferizada por línea.
11. **PKHeX**: ruta de `dotnet` resuelta y cacheada una vez (antes se ejecutaba
    `where dotnet` en cada parseo), DLLs copiadas una sola vez y timeout real de
    30 s con `kill_on_drop` (en Electron el temporizador de 35 s se disparaba
    incluso tras terminar, registrando falsos `TIMEOUT - killing dotnet process`).
12. **Equipo persistido en caché**: `userData/cache/team-<id>.json` permite que el
    overlay muestre el último equipo inmediatamente al arrancar.
13. **Ventana principal/ajustes/Tauri**: sin `nodeIntegration`; la UI llama a
    comandos Tauri tipados.

## Comandos

```powershell
# Generar datos Rust desde JS
npm run gen:rust-data

# Compilar y ejecutar en desarrollo
npm run dev:rust

# Tests (paridad con JS + integración del motor)
npm run test:rust

# Generar oráculo de sprites (fixture para test de paridad)
npm run oracle:sprites

# Build del instalador NSIS
npm run build:rust
# salida: src-tauri/target/release/bundle/nsis/NuzlockeOverlayRUST_<version>_x64-setup.exe
# Instalación por defecto: %LOCALAPPDATA%\NuzlockeOverlayRUST
# (accesos directos NuzlockeOverlayRUST en Escritorio y Menú Inicio)

# Medición de recursos (Rust y línea base Electron)
npm run measure:rust
npm run measure:electron
```

También se puede ejecutar la app compilada sin instalar:

```powershell
src-tauri\target\release\nuzlocke-overlay.exe
```

## Verificación realizada

- `cargo test` (`npm run test:rust`): **4 tests OK**
  - `tests/parity.rs::sprite_resolution_matches_js_oracle`: **1660/1660** casos
    (83 estilos × 15 especies + variantes de forma/shiny/género) con resultado
    idéntico a `src/sprite-scanner.js`.
  - `tests/parity.rs::parser_and_detect_match_js_oracle_on_real_projects`: **6/6**
    saves reales de los proyectos (Emerald, Citra Moon, RFENAME, Citra OR/gen1,
    Radical Red, Blanco .dsv) con detección y parser nativo idénticos a JS.
  - `tests/core.rs::core_engine_smoke`: servidor overlay (overlay, css, js,
    `/api/projects`, `/api/team`), SSE, caché inmutable, rechazo de path traversal,
    watcher con parser nativo Radical Red, cambio de estilo sin revertir tras
    re-parseo, placeholder inmediato, dedupe por hash y modo manual.
  - `tests/core.rs::manual_team_flow_and_placeholders`: equipo manual con
    placeholders y URLs absolutas.
- UI WebView2 verificada vía CDP: `window.api` con 56 métodos, 6 proyectos, 83
  estilos, 35 juegos, equipo de 6 con sprite, selección de proyecto, toggle de
  placeholders (4→6) y cambio de estilo aplicado al instante.
- Instalador NSIS probado en modo silencioso: instala exe + DLL de PKHeX +
  desinstalador, arranca y parsea proyectos con PKHeX, y desinstala limpio.

## Medición de recursos (Windows 11, 16 hilos lógicos)

Mismo escenario realista: tus 6 proyectos, tus sprites (2,19 GB, 78.746 archivos)
y tus saves reales. Scripts: `scripts/measure-rust-real.ps1`,
`scripts/measure-electron-real.ps1`, `scripts/measure-resources.ps1`.

| Escenario | Electron v1.1.2-beta.1 (medido) | Rust + Tauri 2 (medido) |
|---|---|---|
| Arranque (6 proyectos, 5 PKHeX + 1 nativo) | 4 procesos · 361,0 MB WS · 216,2 MB privada · CPU 18,97 % (30,36 s CPU / 10 s) | 7 procesos · 364,3 MB WS · 120,2 MB privada · CPU 0,25 % (0,41 s CPU / 10 s) |
| Ventana abierta, estado estable | 4 procesos · 378,3 MB WS · 234,4 MB privada · CPU 18,36 % (29,38 s CPU / 10 s) | 7 procesos · 364,6 MB WS · 120,1 MB privada · CPU 0 % (0 s CPU / 10 s) |
| Cerrado a bandeja | 4 procesos · 365,5 MB WS · 222,2 MB privada · CPU 20,38 % (32,61 s CPU / 10 s) | **1 proceso · 36,6 MB WS · 12,0 MB privada · CPU 0 % (0 s CPU / 10 s)** |
| GPU de la app | proceso GPU activo | 0 % en bandeja; UI con render por software |
| Ejecutable principal | 176,8 MB | **12,9 MB** |
| Instalado | 290,9 MB | instalador **5,47 MiB** (incluye DLL de PKHeX) |

Notas honestas:
- Con la ventana de configuración abierta, la mayor parte de la memoria son los
  procesos `msedgewebview2` de WebView2 (Chromium), igual que en Electron; la
  ventaja grande está en bandeja (la app pasa la mayor parte del tiempo ahí) y en
  CPU.
- El overlay se renderiza dentro de OBS (Browser Source/CEF): su GPU/CPU depende de
  OBS y de si el estilo usa GIF animados. Las mejoras de nuestro lado son
  `setSpriteSrc` (no recargar imágenes) y las cabeceras de caché inmutables.
- El CPU de Electron incluye el polling de chokidar sobre las carpetas de saves
  (especialmente `C:\Users\jaume.JAUME\Downloads`, con 561 archivos).
- `PKHeX` sigue ejecutándose como sidecar .NET 8 (requisito); se lanza solo cuando
  el save cambia realmente.

## Notificaciones de actualización
Las versiones antiguas (Electron, sin cambios) y la versión Rust comprueban
`https://api.github.com/repos/pokejgameryt-ship-it/nuzlocke-overlay/releases`:
- Toman la primera release **no-prerelease** (`!r.prerelease`) y la comparan con su
  versión (ignorando el sufijo pre-release).
- Por eso la release `v2.0.1-beta.1` se publicó como release normal (no
  pre-release): así todas las versiones anteriores ven el aviso "nueva versión
  disponible" automáticamente, sin modificar su código, y `/releases/latest`
  devuelve `v2.0.1-beta.1`.
- El popup de la app parsea las secciones `### Nuevas funciones` y
  `### Correcciones` (además del aviso de versión nueva); el resto de las notas
  se ve íntegro en GitHub.
- El botón de actualizar descarga el asset `.exe` cuyo nombre contiene `Setup`
  (`NuzlockeOverlayRUST-Setup-2.0.1-beta.1.exe`) y lo abre.

## Diferencias intencionadas respecto a Electron

- `app/app.js`: los `confirm()`/`alert()` nativos de la webview se sustituyeron por
  los modales propios (`showConfirm`/`showAlert`) para evitar un bucle de CPU de
  WebView2 al abrir diálogos nativos. Funciona igual en Electron.
- `app/index.html`: incluye `ipc-tauri.js` antes de `i18n.js`. En Electron el
  archivo detecta que no existe `window.__TAURI__` y no hace nada.
- `app/settings.html`: versión Tauri de `settings.html` (misma UI, API Tauri).
- En la bandeja, cerrar la ventana la destruye (en vez de solo ocultarla).
- `config.json`, `projects/`, `presets/`, `settings.json`, `Fakemon/`,
  `Recursos/`, `logs/` se guardan en `%APPDATA%\nuzlocke-overlay` con el mismo
  formato que Electron, así que comparte datos con la app existente.
