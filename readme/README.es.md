<!-- translation-source: 34110062ee95a05a20c97c13b5c27add84a29c78 -->

> [!NOTE]
> Esta es una traducción de la [documentación oficial en inglés](https://github.com/alex09x/mitts/blob/34110062ee95a05a20c97c13b5c27add84a29c78/README.md) en el commit 3411006.
> La versión canónica y más actualizada es el [README en inglés](https://github.com/alex09x/mitts/blob/main/README.md).

<p align="center">
  <img src="https://raw.githubusercontent.com/alex09x/mitts/main/site/logo.svg" width="96" height="96" alt="Mitts Build logo">
</p>

<h1 align="center">Mitts Build</h1>

<p align="center">
  <b>Trabajo de compilación, contabilizado.</b><br>
  Un sistema de compilación centrado en Rust con una caché de artefactos direccionada por contenido a nivel de máquina
  y seguimiento explícito de entradas. Lee tus archivos <code>Cargo.toml</code> y <code>Cargo.lock</code> existentes.
</p>

<p align="center">
  <a href="https://mittsbuild.com"><img src="https://img.shields.io/badge/site-mittsbuild.com-ff3b30" alt="Website"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-c9ced4" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/language-Rust-1b1d20?logo=rust" alt="Written in Rust">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-1b1d20" alt="Platforms: Linux, macOS, Windows">
  <img src="https://img.shields.io/badge/status-pre--release-ff3b30" alt="Status: pre-release">
  <a href="https://doi.org/10.5281/zenodo.24030067"><img src="https://zenodo.org/badge/DOI/10.5281/zenodo.24030067.svg" alt="DOI: 10.5281/zenodo.24030067"></a>
</p>

<p align="center">
  <a href="#quick-start">Inicio rápido</a> ·
  <a href="#how-it-works">Cómo funciona</a> ·
  <a href="#architecture">Arquitectura</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/docs/architecture.md">Protocolo</a> ·
  <a href="#limitations">Limitaciones</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/ROADMAP.md">Hoja de ruta</a>
</p>

<p align="center">
  <a href="https://github.com/alex09x/mitts/blob/main/README.md">English</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ru.md">Русский</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.zh-CN.md">简体中文</a> ·
  <b><a href="https://github.com/alex09x/mitts/blob/main/readme/README.es.md">Español</a></b> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.pt-BR.md">Português (Brasil)</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ja.md">日本語</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.de.md">Deutsch</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.fr.md">Français</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ko.md">한국어</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ar.md">العربية</a>
</p>

---

Instálalo en Linux o macOS y compila cualquier proyecto de Cargo:

```sh
curl -fsSL https://mittsbuild.com/install.sh | sh
cd your-cargo-project
mitts build
```

Windows y los detalles: [Inicio rápido](#quick-start).

<p align="center">
  <img src="https://raw.githubusercontent.com/alex09x/mitts/main/site/media/mitts-vs-cargo.gif" width="920" alt="Mitts y Cargo compilan el mismo commit de delta lado a lado en dos worktrees de git nuevos: Mitts termina en 10,4 segundos y Cargo en 26,8 segundos">
</p>

<p align="center">
  <sub>El mismo commit de <a href="https://github.com/dandavison/delta">delta</a>, dos worktrees de git nuevos, ambas compilaciones iniciadas a la vez en un MacBook Pro (M3 Pro). Mitts 0.5.19: 10,4 s, 1 unidad compilada y 284 restauradas desde la caché compartida. Cargo: 26,8 s. Reproducido a velocidad 2,5×; los temporizadores muestran el tiempo real. Grabado en <a href="https://github.com/alex09x/tako">Tako</a>.</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-light.svg" width="920" alt="Compilar 12 worktrees de 100 proyectos de Rust en un Mac toma 13 minutos con Mitts y 76 minutos con Cargo; las ejecuciones del compilador bajan de 90,961 a 6,905 y la escritura en disco de 641 GB a 112 GB">
  </picture>
</p>

<p align="center">
  <sub>100 proyectos de código abierto (90 en Linux x86_64), 12 worktrees cada uno, compilados a la vez en tres máquinas. Cargo y Cargo + sccache como referencias, incluidos los casos en los que Mitts no es más rápido: <a href="#performance">Rendimiento</a> · <a href="https://mittsbuild.com/the-hundred/">The Hundred</a></sub>
</p>

Mitts planifica el espacio de trabajo por sí mismo e invoca a `rustc` directamente. Cada
acción de compilación obtiene una clave derivada de todas sus entradas. El resultado se
almacena una sola vez en un almacén inmutable a nivel de máquina y se restaura en cada
espacio de trabajo que lo necesite, a través de proyectos, árboles de trabajo (worktrees)
y ramas.

Si una entrada no se puede contabilizar con certeza, la acción se recompila en lugar de adivinarse.

<a id="the-problem"></a>
## El problema

La caché de compilación de Cargo reside en el directorio `target/` de cada espacio de trabajo. Cualquier operación que cree un nuevo `target/` comienza desde cero:

- un segundo clon o `git worktree` del mismo repositorio,
- cambiar a una rama que modifica `Cargo.lock` y luego volver a la anterior,
- otro proyecto que depende de los mismos crates con las mismas características (features),
- agentes de programación paralelos, cada uno trabajando en su propio worktree.

Los mismos `serde`, `syn` o `tokio` se compilan una y otra vez, y cada copia consume espacio en disco.

Las soluciones habituales tienen aristas problemáticas:

- **Un `CARGO_TARGET_DIR` compartido** serializa las compilaciones detrás de un único bloqueo, y los proyectos con diferentes conjuntos de características sobrescriben los artefactos de los demás.
- **Un wrapper del compilador como sccache** observa una invocación de `rustc` a la vez. Su clave depende de rutas absolutas a menos que estén normalizadas, y los crates que invocan al enlazador (`bin`, `proc-macro`, `dylib`) no se almacenan en caché. Cargo sigue planificando la compilación y ejecutando cada script de compilación.

Mitts toma un camino diferente: reemplaza el ejecutor de Cargo, no el compilador. Ve el grafo completo de unidades (unit graph), lo que le permite identificar cada unidad según las claves de sus dependencias, almacenar en caché las unidades de enlace y las ejecuciones de scripts de compilación, y permitir que varias compilaciones compartan un almacén de forma segura.

<a id="highlights"></a>
## Aspectos destacados

- **Reutilización entre espacios de trabajo.** Un único almacén por máquina. Una dependencia compilada para una copia de trabajo se restaura en la siguiente con las mismas entradas.
- **Tus propios crates se quedan en `target/`.** Los miembros del workspace y las dependencias por ruta se guardan en un almacén dentro del directorio target, una versión de cada uno: una compilación sin cambios los restaura, una edición los reemplaza y `mitts clean` los elimina. `MITTS_SHARE_WORKSPACE_CRATES=1` los guarda también en el almacén compartido, de modo que un segundo worktree del mismo commit los reutiliza.
- **Claves completas.** Cadena de herramientas (toolchain), destino (target), perfil, opciones, características, contenido de fuentes, claves de dependencias y entorno rastreado. Las entradas desconocidas implican una recompilación.
- **Los manifiestos de Cargo siguen siendo el contrato.** Sin nuevos manifiestos, sin un segundo archivo de bloqueo. Los flujos de trabajo de compilación, prueba, lint, cobertura y fuentes de publicación de este repositorio se ejecutan a través de Mitts; no invocan la CLI de Cargo. La interoperabilidad externa con Cargo sigue estando disponible para los consumidores.
- **Las unidades de enlace y los scripts de compilación se almacenan en caché.** Los ejecutables, pruebas, macros procedimentales y ejecuciones de scripts de compilación se identifican mediante claves y se almacenan, no solo las bibliotecas `rlib`.
- **Las compilaciones concurrentes cooperan.** Bloqueos por clave: dos terminales o worktrees que necesitan la misma dependencia la compilan una sola vez. Un único servidor de trabajos (jobserver) limita el paralelismo para todos los procesos de Mitts en la máquina.
- **Uso compartido seguro.** Los objetos del almacén son inmutables: publicados atómicamente, almacenados en modo de solo lectura y restaurados mediante reflink o copia. `MITTS_VERIFY_RESTORE=1` vuelve a calcular el hash de cada objeto antes de restaurarlo (el valor predeterminado confía en el almacén, lo que ahorra una lectura de cada byte restaurado). Donde el sistema de archivos no admite reflink, la restauración crea un enlace duro (hardlink) del objeto del almacén de solo lectura dentro de `target/` en lugar de copiar sus bytes: el inodo compartido permanece en `0o444` (`0o555` para ejecutables), el índice de target rechaza un enlace que haya adquirido bits de escritura y Mitts solo reemplaza los archivos del espacio de trabajo mediante renombrado. Nunca habrá un enlace con permisos de escritura a un objeto del almacén. `MITTS_STORE_HARDLINKS=0` mantiene copias privadas para espacios de trabajo donde otras herramientas escriben in situ.
- **Preparación del espacio de trabajo con zero-copy.** Los alias de bibliotecas dentro del espacio de trabajo, los binarios secundarios y la preparación atómica de unidades utilizan enlaces duros y promoción por renombrado dentro del espacio de trabajo sin copiar bytes. Cuando `MITTS_CACHE_DIR` y el `target/` del espacio de trabajo residen en el mismo volumen del sistema de archivos, las promociones de preparación operan sin copiar bytes; a través de puntos de montaje distintos, recurren de manera transparente a una copia segura.
- **Una ruta rápida sin operaciones (no-op fast path).** Un espacio de trabajo sin cambios omite la planificación y la generación de claves.
- **Una única CLI.** `build`, `run`, `check`, `clippy`, `fmt`, `test` (con doctests), `coverage`, `explain`, `fetch`, `gc`, `clean`.

<a id="quick-start"></a>
## Inicio rápido

Instala la versión nativa firmada más reciente:

```sh
curl -fsSL https://mittsbuild.com/install.sh | sh
```

En Windows (x86-64, PowerShell; desde 0.5.0):

```powershell
irm https://mittsbuild.com/install.ps1 | iex
```

Para compilar desde el código fuente del repositorio, primero instala la última versión publicada de Mitts y luego usa Mitts para compilar el repositorio:

```sh
git clone https://github.com/alex09x/mitts
cd mitts
mitts build --release
MITTS_JOBS=2 mitts build     # limit concurrent native build units
install -m755 target/release/mitts "$HOME/.cargo/bin/mitts"
```

Luego ejecútalo dentro de cualquier espacio de trabajo de Cargo:

```sh
mitts build                  # compile into target/debug/
mitts build --release
mitts run                    # build and run a binary
mitts test                   # unit, integration and doc tests
mitts test --tests -p foo    # Cargo-style target selection
mitts test -c                # every test in its own process, all the cores (-c=8: 8): docs/test-concurrency.md
mitts test --all-targets --no-run  # compile tests, examples and benchmarks
mitts bench                  # build benchmark targets (bench profile) and run them with --bench
mitts bench --bench speed -- --save-baseline main
# The cache stays under MITTS_CACHE_MAX_BYTES (default 100G) by itself: docs/cache-limits.md
mitts llvm-cov --ignore-filename-regex 'tests/' --fail-under-lines 80
mitts check | clippy | fmt | coverage
mitts explain                # the plan, units and why each is cached or not
mitts fetch                  # prefetch dependencies into the source store
mitts package                # create and verify a source archive
mitts publish --dry-run      # prepare publication without uploading
mitts gc                     # prune the shared store within quotas
mitts clean                  # remove the target directory (-p, --doc, --dry-run)
```

Todos los demás comandos de Cargo también están, con las opciones y la salida de Cargo:

```sh
mitts new | init             # a package, its git repository, workspace membership
mitts add serde -F derive    # edit Cargo.toml in place, then the lock
mitts remove | update | generate-lockfile | tree | pkgid | locate-project
mitts doc --open             # rustdoc for the package and its dependencies
mitts fix --edition          # apply rustc's machine-applicable suggestions
mitts vendor                 # copy every dependency into vendor/ for offline builds
mitts install ripgrep        # build a binary with the shared cache into ~/.cargo/bin
mitts search | info | login | logout | owner | yank | report | version
```

La lista completa, con los pocos puntos en que Mitts difiere, está en [docs/cargo-commands.md](https://github.com/alex09x/mitts/blob/main/docs/cargo-commands.md).

Para proyectos de Git, el empaquetado requiere un repositorio limpio salvo que se indique `--allow-dirty`. Los patrones `include` del manifiesto pueden seleccionar archivos ignorados; los paquetes anidados del espacio de trabajo y los directorios con enlaces simbólicos aún no son compatibles. `mitts publish` publica en crates.io, o en otro registro con `--registry`, y lee el token de `CARGO_REGISTRY_TOKEN`, `mitts login` o `--token`.

Mitts escribe las salidas de compilación en los directorios habituales de Cargo `target/debug/` y `target/release/`. `CARGO_TARGET_DIR` y `--target-dir` seleccionan una raíz de salida diferente. Su caché compartida es independiente (`--cache-dir`, si no `$MITTS_CACHE_DIR`, si no `$XDG_CACHE_HOME/mitts`, si no `~/.cache/mitts`). El almacén de artefactos, la caché de acciones, los bloqueos, el jobserver, el almacén de fuentes, los espejos de git y la caché de índices residen bajo esa única raíz.

Las dependencias de Git, públicas o privadas, son clonadas por el propio Mitts usando el `git` del sistema, por lo que tus claves SSH, agente, asistentes de credenciales y `GIT_SSH_COMMAND` se aplican exactamente igual que en la línea de comandos; las solicitudes interactivas están deshabilitadas, por lo que una credencial faltante falla de inmediato en lugar de bloquear el proceso. Nada pasa a través de Cargo. Una copia de trabajo que Cargo ya haya creado en `~/.cargo/git/checkouts` se reutiliza en lugar de clonarse nuevamente.

Cualquier otra forma en que Cargo obtiene un crate funciona de la misma manera, a partir de la misma configuración:

- **Registros alternativos**: `[registries.<name>] index = "sparse+https://…"` y `registry = "<name>"` en la dependencia. Los tokens provienen de los proveedores de credenciales de Cargo, en el orden de Cargo: `cargo:token` (el entorno y `credentials.toml`), `cargo:macos-keychain`, `cargo:libsecret`, `cargo:token-from-stdout <command>`, y complementos como `cargo-credential-1password` mediante el protocolo de proveedores de credenciales, configurado por `[registry] global-credential-providers`, `[registries.<name>] credential-provider` y `[credential-alias]`. Un registro cuyo `config.json` requiere autenticación (`auth-required`) falla con un mensaje claro cuando ningún proveedor tiene un token. Los registros basados en índice git se rechazan: utiliza el protocolo sparse.
- **Espejos (Mirrors)**: `[source.crates-io] replace-with = "<name>"` con `[source.<name>] registry = "sparse+https://…"`. Los bytes proceden del espejo, mientras que `Cargo.lock` sigue indicando crates.io, exactamente como lo genera Cargo.
- **Fuentes vendoreadas**: `[source.vendored-sources] directory = "vendor"` de `cargo vendor`. Los paquetes se verifican contra su `.cargo-checksum.json` y se copian al almacén; no se realiza ningún acceso a la red, incluidos los paquetes git. Sin un lockfile, el directorio vendor actúa como índice.
- **`[patch]`**: `[patch.crates-io] foo = { path = … }` o `{ git = … }` reemplaza el paquete del registro; sin un lockfile, el reemplazo se resuelve y fija, debiendo satisfacer el requisito de versión, igual que con Cargo.

La sección `[env]` en una configuración de Cargo se aplica a rustc, a los scripts de compilación y a los programas que inician `mitts run` y `mitts test`, siguiendo las reglas `force` y `relative` de Cargo; los archivos de configuración son entradas, por lo que un valor modificado recompila aquello que lo leyó.

Sin un `Cargo.lock`, Mitts resuelve uno de la misma manera que Cargo: la versión más alta no retirada (non-yanked) por requisito, las características fluyendo a lo largo de las aristas, las dependencias opcionales incluidas solo cuando una característica las activa, una versión por rango de compatibilidad. El resultado es un lockfile que Cargo acepta como propio.

### GitHub Actions

Este repositorio también es una GitHub Action, **Setup Mitts**: instala una versión verificada de Mitts (el archivo se comprueba con las sumas SHA-256 publicadas) y restaura la caché de compilación de Mitts; `alex09x/mitts/save` la poda y la guarda al final del job. Linux x86-64 y ARM64, macOS en Apple Silicon, Windows x86-64.

```yaml
steps:
  - uses: actions/checkout@v4
  - uses: dtolnay/rust-toolchain@stable
  - uses: alex09x/mitts@v0
  - run: mitts test
  - uses: alex09x/mitts/save@v0
    if: always()
```

Entradas, salidas, la clave de caché y los límites: [docs/github-action.md](https://github.com/alex09x/mitts/blob/main/docs/github-action.md).
Ficha en GitHub Marketplace: [Setup Mitts](https://github.com/marketplace/actions/setup-mitts).

<a id="how-it-works"></a>
## Cómo funciona

```text
Cargo.toml + Cargo.lock
        │
        ▼
 resolve ─── reuse Cargo.lock, or resolve against the crates.io sparse index
        │
        ▼
 fetch ───── download .crate archives in parallel, verify, unpack once per machine;
        │    clone git dependencies with the system git at the locked commit
        │
        ▼
 plan ────── compilation units: lib · bin · test · build script · proc macro
        │    with features, targets and dependency edges (Cargo's resolver rules)
        ▼
 key ─────── SHA-256 over toolchain, target, profile, flags, features,
        │    source contents, dependency keys and tracked environment
        ▼
 execute ─── parallel DAG of direct rustc calls, pipelined on .rmeta
             hit  → restore from the store (reflink, read-only link or copy)
             miss → lock the key, compile, publish atomically to the store
```

La clave de una unidad incluye las **claves** de sus dependencias, no sus bytes de salida, por lo que cualquier cambio por debajo de una unidad modifica su clave. Los scripts de compilación se ejecutan en un directorio de preparación; sus directivas (`rustc-cfg`, `rustc-link-*`, `rustc-env`, …) se incorporan a la clave de la unidad que configuran, y sus declaraciones `rerun-if-*` deciden cuándo se puede reutilizar una ejecución almacenada en caché.

Tras una compilación exitosa, Mitts registra una instantánea (snapshot) del espacio de trabajo. Si nada ha cambiado en él, la siguiente compilación salta directamente al resultado. Cualquier discrepancia recurre a la compilación completa basada en claves, por lo que la ruta rápida nunca omite el trabajo prescrito por el protocolo.

El protocolo completo —derivación de claves, bloqueos, scripts de compilación, ruta rápida, diseño del almacén y recolección de basura— se encuentra en [docs/architecture.md](https://github.com/alex09x/mitts/blob/main/docs/architecture.md).

<a id="architecture"></a>
## Arquitectura

Mitts consiste en un núcleo independiente del lenguaje con adaptadores de lenguaje sobre él. El núcleo desconoce los detalles de Cargo; el adaptador de Rust convierte un espacio de trabajo de Cargo en acciones identificadas por clave.

```text
                 ┌──────────────────────────────────────────────┐
  mitts CLI ───▶ │ Rust adapter                                 │
  (src/cli)      │ manifest · resolver · fetcher · features     │
                 │ planner · keys · DAG runner · build scripts  │
                 ├──────────────────────────────────────────────┤
                 │ C/C++ adapter (experimental, Mitts.toml)     │
                 └──────────────────────┬───────────────────────┘
                                        │ actions + keys
                 ┌──────────────────────▼───────────────────────┐
                 │ Core                                         │
                 │ content-addressed store · action cache       │
                 │ key locks · jobserver · fast path · GC       │
                 └──────────────────────────────────────────────┘
```

| Ruta | Qué reside allí |
| --- | --- |
| `src/cli/` | Controladores de comandos: `build`, `test`, `clippy`, `explain`, … |
| `src/adapter/rust/` | Semántica de Cargo: manifiestos, lockfile, índice sparse, resolución de características, planificación de unidades, claves de acciones, ejecutor DAG, scripts de compilación, doctests |
| `src/adapter/c/` | Adaptador experimental C/C++ sobre el mismo almacén |
| `src/core/` | Almacén independiente del lenguaje (`cas.rs`), caché de acciones, bloqueos, jobserver, ruta rápida (`build_lock*.rs`), GC, reflinks |
| `docs/` | [Protocolo](https://github.com/alex09x/mitts/blob/main/docs/architecture.md), [decisiones de diseño](https://github.com/alex09x/mitts/blob/main/docs/decisions), [escenarios](https://github.com/alex09x/mitts/blob/main/docs/scenarios) |
| `tests/` | Pruebas de integración, incluidas pruebas de paridad con Cargo y de invalidación de caché |
| `scripts/` | Conjunto de herramientas para pruebas comparativas (benchmarks) y auditorías |
| `fixtures/` | Proyectos mínimos en Rust y C utilizados por las pruebas |

<a id="what-invalidates-the-cache"></a>
## Qué invalida la caché

Un acierto de caché requiere que coincidan todas las entradas indicadas a continuación. Si Mitts no puede observar una entrada, no reutiliza el resultado.

| Entrada | Rastreado como |
| --- | --- |
| Cadena de herramientas | Salida de `rustc -vV` |
| Destino y perfil | Tripleta de destino, configuración de perfil, `RUSTFLAGS` y rustflags de la configuración de Cargo |
| Características | Conjunto resuelto de características de la unidad (resolver 1 o 2, como haría Cargo) |
| Fuentes | Hashes de contenido de los archivos del paquete y de cada archivo que rustc informe haber leído (`include_str!`, `include_bytes!`, módulos) |
| Dependencias | Las claves de acción de todas las unidades de dependencia |
| Entorno | Parámetros relevantes de `CARGO_*` y `RUST_*`, y variables leídas mediante `env!` / `option_env!`, registrando explícitamente `<unset>` |
| Configuración de Cargo | Los archivos `.cargo/config(.toml)` que leería Cargo |
| Scripts de compilación | Sus directivas, `OUT_DIR`, el contenido de las rutas `rerun-if-changed` y de las bibliotecas estáticas que nombran, y los valores de las variables `rerun-if-env-changed` |

Los programas `rustc-wrapper` y `rustc-workspace-wrapper` configurados se invocan para la compilación. Dado que un wrapper arbitrario puede depender de entradas no rastreadas, Mitts deshabilita la reutilización de la caché de acciones y de la caché de scripts de compilación mientras cualquiera de los dos wrappers esté activo. Esto puede hacer que esas compilaciones sean más lentas.

Algunas macros procedimentales leen archivos de tu paquete durante su expansión: `sqlx` comprueba consultas contra `.sqlx/`, `askama` compila `templates/`, `rust-embed` e `include_dir` incrustan directorios completos. rustc solo tiene conocimiento de estas lecturas cuando la macro las registra, por lo que debes declarar estos crates en el `Cargo.toml` raíz:

```toml
[workspace.metadata.mitts]          # [package.metadata.mitts] in a single crate
impure-proc-macros = ["sqlx", "askama", "rust-embed"]
```

Los crates que dependen de una macro listada se identifican por cada archivo en su paquete y por su ruta absoluta: una plantilla editada los recompila, y otra copia de trabajo nunca los reutiliza. Cualquier otra macro se considera pura, y las unidades que dependen de ella se comparten entre worktrees. Nombra el crate del que dependes; el crate de macros que este incluye (`sqlx-macros`) también funciona.

<a id="comparison"></a>
## Comparación

Una comparación cualitativa de cómo cada herramienta reutiliza el trabajo. No constituye una afirmación de rendimiento.

| | Cargo | Cargo + sccache | Mitts |
| --- | --- | --- | --- |
| Lee `Cargo.toml` / `Cargo.lock` tal cual | sí | sí | sí |
| Reutilización entre espacios de trabajo y worktrees | no (por cada `target/`) | sí, por llamada a `rustc` | sí, por unidad |
| La clave depende de la ruta de la copia de trabajo | — | sí, a menos que esté normalizada | no para crates del registro; para crates del espacio de trabajo solo si no son elegibles |
| Almacena en caché unidades `bin`, pruebas y `proc-macro` | — | no | sí |
| Almacena en caché ejecuciones de scripts de compilación | no | no | sí |
| Compilaciones concurrentes de una misma dependencia | esperan en el bloqueo de `target/` | ambas pueden compilar si hay fallo de caché | una compila, la otra reutiliza |
| Caché remota / de equipo | no | sí (S3, GCS, Redis, …) | [S3](https://github.com/alex09x/mitts/blob/main/docs/s3-cache.md) (opcional) |
| Windows | sí | sí | sí (x86-64 MSVC) |

Bazel y Buck2 resuelven un problema más amplio —compilaciones herméticas y multilingües con ejecución remota— pero requieren sus propios archivos de compilación en lugar de `Cargo.toml`.

<a id="limitations"></a>
## Limitaciones

Mitts se encuentra en fase pre-release. Ten en cuenta lo siguiente antes de confiar en él:

- S3 está desactivado por defecto. Concede permiso de escritura solo a equipos de compilación de confianza. Las compilaciones de CMake pueden subir binarios y diagnósticos.
- Mitts recompila los crates si no puede rastrear las lecturas de `env!`. Consulta `mitts explain`. Para compartir crates locales, activa `MITTS_SHARE_WORKSPACE_CRATES=1`.
- **Crates del espacio de trabajo entre copias de trabajo.** Tus propios crates se reutilizan entre worktrees únicamente cuando su clave puede independizarse de la ruta (sin lecturas de `CARGO_MANIFEST_DIR` / `CARGO_MANIFEST_PATH`, sin script de compilación, sin macros procedimentales impuras declaradas). De lo contrario, la clave incluye la ruta absoluta. En macOS, las entradas debug stabs del enlazador se escriben relativas al espacio de trabajo (`-oso_prefix`), por lo que los binarios enlazados también se comparten; inicia el depurador en la raíz del espacio de trabajo para que localice los archivos objeto de las dependencias. Los de tus propios crates todavía no se registran: en macOS, un backtrace muestra sus funciones sin archivo ni línea.
- **Las macros que leen tus archivos deben ser declaradas por ti.** Una macro procedimental se considera pura a menos que el proyecto la enumere (ver arriba). Los dependientes de una macro listada rastrean cada archivo de su paquete; una macro no listada que lea un archivo sin registrarlo ante rustc puede generar un resultado desactualizado, exactamente igual que con Cargo.
- **Los scripts de compilación no están en un sandbox.** Un script que lea archivos o variables no declarados mediante `rerun-if-*` puede producir un resultado obsoleto, exactamente igual que con Cargo.
- **Las características no compatibles de Cargo fallan de forma explícita.** Por ejemplo, `--profile` o patrones globales con comodines en directorios intermedios en `workspace.members`. Mitts informa de ellos en lugar de hacer conjeturas.
- **Zero-copy en el mismo sistema de archivos.** La promoción de unidades sin copia desde la preparación requiere que `MITTS_CACHE_DIR` y el directorio `target/` del espacio de trabajo residan en el mismo punto de montaje del sistema de archivos. Al cruzar límites de sistemas de archivos, se recurre de forma segura a la copia estándar.

**No uses Mitts todavía** si necesitas una caché de equipo o una versión estable. En esos casos, Cargo (opcionalmente con sccache) es la opción segura.

<a id="performance"></a>
## Rendimiento

Medido con Mitts `0.3.17` en **100 proyectos de Rust de código abierto** en macOS (Apple M2 Ultra, APFS) y Linux ARM64 (XFS), y **90** en Linux x86_64 (AMD Ryzen 9 9950X, XFS), frente a `cargo` estándar y `cargo` con `sccache` (`0.17.0`). Cada lectura corresponde a la mediana de 3 repeticiones verificando la paridad en diagnósticos, códigos de salida y resultados de pruebas; todos los proyectos medidos permanecen en los totales (`0`, `7` y `0` ejecuciones marcadas con ruido), y ninguna cifra supera la medición: las referencias se truncan y Mitts se redondea al alza ([ROADMAP M8](https://github.com/alex09x/mitts/blob/main/ROADMAP.md)). El estudio completo, cada proyecto y la metodología están en [mittsbuild.com/the-hundred](https://mittsbuild.com/the-hundred/).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-light.svg" width="920" alt="Tiempo de compilación del proyecto mediano en seis escenarios: Cargo, Cargo + sccache y Mitts">
  </picture>
</p>

Cada fila muestra el tiempo de compilación del proyecto mediano (la mediana propia de cada herramienta sobre los proyectos, en escala lineal por fila), junto al número de proyectos en los que Mitts terminó primero. En macOS, el proyecto mediano compila sus 12 worktrees en **32 s** con `cargo`, **31 s** con `cargo` + `sccache` y **3.8 s** con Mitts. Con un almacén local precalentado, un segundo worktree limpio tarda **1.7 s**, **1.6 s** y **79 ms**; un cambio de rama **627 ms**, **209 ms** y **27 ms**; y una compilación sin cambios **100 ms**, **41 ms** y **9 ms**. Mitts termina primero en 99–100 de 100 proyectos en esos cuatro escenarios (71 de 71 en el segundo worktree).

Dónde Mitts no gana:

- **Compilación en frío, caché vacía.** `cargo` estándar termina primero en 71 de 100 proyectos en macOS (60 de 90 en Linux x86_64, 77 de 100 en Linux aarch64), por hasta 6.2 s en los más grandes, porque Mitts calcula el hash de las entradas y llena un almacén vacío. El proyecto mediano tarda **1.7 s** con `cargo` y **2.0 s** con Mitts. Mitts supera a un `sccache` en frío (**2.4 s**, Mitts primero en 86 de 100).
- **Editar un archivo.** El proyecto mediano tarda **364 ms** con `cargo`, **596 ms** con `sccache` y **315 ms** con Mitts, y Mitts termina primero en 49 de 71 proyectos frente a `cargo`. `cargo` es primero en los otros 22 (21 de 64 en x86_64, 29 de 71 en aarch64), por hasta 2.6 s en macOS y 8.6 s en x86_64, porque reutiliza la compilación incremental de `rustc` dentro de un crate grande mientras que Mitts almacena en caché unidades de crate completas.
- **Reproducción de 10 commits** (no incluida en el gráfico): resultado dividido, con Mitts primero en 58 de 100 proyectos en macOS y medianas cercanas (**5.6 s** con `cargo`, **5.8 s** con Mitts).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-light.svg" width="920" alt="Marcador de compilación de 12 worktrees en 100 proyectos de Rust: tiempo, CPU, ejecuciones del compilador y escritura en disco">
  </picture>
</p>

Compilación de **12 worktrees en paralelo** sobre 4 commits en todos los proyectos, totales por máquina:

| Máquina | Tiempo: `cargo` / `sccache` / Mitts | Ejecuciones de `rustc`: `cargo` / Mitts | Escritura en disco: `cargo` / Mitts |
|---|---|---|---|
| macOS, APFS, M2 Ultra (100 proyectos) | 76 min / 73 min / **13 min** | 90,961 / **6,905** | 641 GB / **112 GB** |
| Linux x86_64, XFS, Ryzen 9 9950X (90 proyectos) | 60 min / 52 min / **9 min** | 75,049 / **6,162** | 651 GB / **106 GB** |
| Linux aarch64, XFS (100 proyectos) | 78 min / 76 min / **22 min** | 90,544 / **7,348** | 743 GB / **121 GB** |

El tiempo de CPU en macOS baja de **20.3 h** (`cargo`) y **8.0 h** (`sccache`) a **2.7 h**. La máquina x86_64 midió 90 proyectos, no 100: faltan diez proyectos en esa ejecución (similar, smallvec, smol, syntect, tealdeer, tera, textwrap, tokei, tower-http, xh), y la causa no está registrada.


<a id="status"></a>
## Estado

| Área | Estado |
| --- | --- |
| Lectura de `Cargo.toml` / `Cargo.lock`, resolución mediante índice sparse | completado |
| Resolución de características (resolver 1 y 2) | completado |
| Descargador paralelo y almacén global de fuentes | completado |
| Ejecutor DAG nativo, `rustc` en cascada (pipelined), jobserver | completado |
| Almacén direccionado por contenido y caché de acciones | completado |
| Ejecución y almacenamiento en caché de scripts de compilación | completado |
| Ruta rápida sin operaciones (No-op fast path) | completado |
| `check`, `clippy`, `fmt`, `test` (incl. doctests), `coverage` | completado |
| Recolección de basura conservadora con cuotas | completado |
| Adaptador C/C++ sobre el mismo almacén | experimental |
| [`mitts cmake build`](https://github.com/alex09x/mitts/blob/main/docs/cmake.md) (Linux) | experimental |
| Claves independientes de la ruta para crates del espacio de trabajo | parcial |
| Estudio de benchmarks reproducible | completado |
| Caché remota / para equipos | [S3](https://github.com/alex09x/mitts/blob/main/docs/s3-cache.md) (opcional) |
| Windows (x86-64 MSVC) | hecho, binarios con 0.5.0 |
| Compilación cruzada (`--target`) | hecho |

Hitos y evidencias: [ROADMAP.md](https://github.com/alex09x/mitts/blob/main/ROADMAP.md).

<a id="faq"></a>
## Preguntas frecuentes (FAQ)

**¿Reemplaza Mitts a Cargo?**
Mitts lee los manifiestos y archivos de bloqueo existentes de Cargo y proporciona el flujo de trabajo de compilación y pruebas de Rust para este proyecto. Sus propios flujos de trabajo de CI y de publicación utilizan Mitts sin invocar a Cargo. Cargo sigue estando disponible para los usuarios externos que lo necesiten.

**¿Puedo usarlo en CI?**
Sí. Cada ejecutor tiene una caché local. Los ejecutores también pueden compartir resultados de compilación compatibles mediante un bucket privado de S3.

**¿Entrará en conflicto con rust-analyzer o las salidas existentes de Cargo?**
Mitts utiliza las mismas rutas de salida predeterminadas que Cargo. Su almacén de artefactos compartido permanece independiente, y `mitts clean` elimina el directorio de destino como `cargo clean`, esperando a una compilación de Cargo que lo esté usando; el almacén compartido no se toca.

**¿Dónde está la caché y cómo la limpio?**
`--cache-dir`, si no `$MITTS_CACHE_DIR`, `$XDG_CACHE_HOME/mitts` o `~/.cache/mitts`; todo lo que Mitts almacena en caché reside bajo esa única raíz. Utiliza `mitts gc` para limpiar dentro de las cuotas; eliminar el directorio también es seguro cuando no hay ninguna compilación en ejecución.

**¿Por qué no se almacenó en caché una unidad?**
Ejecuta `mitts explain`. Muestra cada unidad y la razón por la cual es o no apta para la caché.

<a id="design-rules"></a>
## Reglas de diseño

- Mantener la orquestación de compilación y caché independiente del lenguaje. La semántica de los lenguajes reside en adaptadores; Rust es el primero.
- Un acierto de caché requiere entradas completas y rastreadas. Las entradas desconocidas se tratan como modificadas.
- Los artefactos compartidos son inmutables y se verifican antes de su uso. El estado mutable permanece en cada espacio de trabajo. Sin enlaces duros a archivos con permisos de escritura, sin trucos de marcas de tiempo.
- La limpieza nunca toca los artefactos de una compilación activa.

Reglas para colaboradores y agentes: [AGENTS.md](https://github.com/alex09x/mitts/blob/main/AGENTS.md).
Decisiones de arquitectura: [docs/decisions](https://github.com/alex09x/mitts/blob/main/docs/decisions).

<a id="author"></a>
## Autor

[Alexander Panasenko](https://prod.codes/about/) · alex@prod.codes ·
[mittsbuild.com](https://mittsbuild.com)

<a id="citation"></a>
## Cómo citar

Para citar Mitts, usa la versión archivada. El DOI de concepto [10.5281/zenodo.24030067](https://doi.org/10.5281/zenodo.24030067) siempre apunta a la última versión; el DOI de la versión 0.6.9 es [10.5281/zenodo.25578614](https://doi.org/10.5281/zenodo.25578614). La opción «Cite this repository» de GitHub lee [CITATION.cff](https://github.com/alex09x/mitts/blob/main/CITATION.cff).

```bibtex
@software{panasenko_2026_25527282,
  author    = {Panasenko, Alexander},
  title     = {Mitts Build — Rust-first build system with a machine-wide, content-addressed artifact cache},
  year      = {2026},
  publisher = {Zenodo},
  version   = {0.6.9},
  doi       = {10.5281/zenodo.25578614},
  url       = {https://doi.org/10.5281/zenodo.25578614}
}
```

## Cómo contribuir

Los informes de errores y los pull requests son bienvenidos. [CONTRIBUTING.md](https://github.com/alex09x/mitts/blob/main/CONTRIBUTING.md) (en inglés) explica cómo informar de un error, cómo compilar y probar el repositorio con Mitts y por dónde empezar ([good first issues](https://github.com/alex09x/mitts/labels/good%20first%20issue)).

<a id="license"></a>
## Licencia

Doble licencia bajo [MIT](https://github.com/alex09x/mitts/blob/main/LICENSE-MIT) O [Apache-2.0](https://github.com/alex09x/mitts/blob/main/LICENSE-APACHE), a tu elección.
