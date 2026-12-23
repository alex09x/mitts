<!-- translation-source: 34110062ee95a05a20c97c13b5c27add84a29c78 -->

> [!NOTE]
> Это перевод официальной англоязычной документации для коммита [3411006](https://github.com/alex09x/mitts/blob/34110062ee95a05a20c97c13b5c27add84a29c78/README.md).
> Канонической и наиболее актуальной версией является [README на английском языке](https://github.com/alex09x/mitts/blob/main/README.md).

<p align="center">
  <img src="https://raw.githubusercontent.com/alex09x/mitts/main/site/logo.svg" width="96" height="96" alt="Mitts Build logo">
</p>

<h1 align="center">Mitts Build</h1>

<p align="center">
  <b>Работа сборки — под полным учетом.</b><br>
  Система сборки с фокусом на Rust с общесистемным контентно-адресуемым кэшем артефактов
  и явным отслеживанием входных данных. Она читает ваши существующие <code>Cargo.toml</code> и <code>Cargo.lock</code>.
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
  <a href="#quick-start">Быстрый старт</a> ·
  <a href="#how-it-works">Как это работает</a> ·
  <a href="#architecture">Архитектура</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/docs/architecture.md">Протокол</a> ·
  <a href="#limitations">Ограничения</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/ROADMAP.md">План развития</a>
</p>

<p align="center">
  <a href="https://github.com/alex09x/mitts/blob/main/README.md">English</a> ·
  <b><a href="https://github.com/alex09x/mitts/blob/main/readme/README.ru.md">Русский</a></b> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.zh-CN.md">简体中文</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.es.md">Español</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.pt-BR.md">Português (Brasil)</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ja.md">日本語</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.de.md">Deutsch</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.fr.md">Français</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ko.md">한국어</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ar.md">العربية</a>
</p>

---

Установите на Linux или macOS и соберите любой Cargo-проект:

```sh
curl -fsSL https://mittsbuild.com/install.sh | sh
cd your-cargo-project
mitts build
```

Windows и подробности: [Быстрый старт](#quick-start).

<p align="center">
  <img src="https://raw.githubusercontent.com/alex09x/mitts/main/site/media/mitts-vs-cargo.gif" width="920" alt="Mitts и Cargo собирают один и тот же коммит delta рядом, в двух свежих git worktree: Mitts заканчивает за 10,4 секунды, Cargo за 26,8 секунды">
</p>

<p align="center">
  <sub>Один коммит <a href="https://github.com/dandavison/delta">delta</a>, два свежих git worktree, обе сборки запущены одновременно на MacBook Pro (M3 Pro). Mitts 0.5.19: 10,4 с, 1 юнит скомпилирован, 284 взяты из общего кэша. Cargo: 26,8 с. Видео ускорено в 2,5 раза, таймеры показывают реальное время. Записано в <a href="https://github.com/alex09x/tako">Tako</a>.</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-light.svg" width="920" alt="Сборка 12 worktree для 100 проектов на Rust на Mac занимает 13 минут с Mitts и 76 минут с Cargo; число запусков компилятора снижается с 90,961 до 6,905, а запись на диск — с 641 GB до 112 GB">
  </picture>
</p>

<p align="center">
  <sub>100 проектов с открытым исходным кодом (90 на Linux x86_64), по 12 worktree в каждом, собираются одновременно на трех машинах. Базовые линии — Cargo и Cargo + sccache, включая случаи, где Mitts не быстрее: <a href="#performance">Производительность</a> · <a href="https://mittsbuild.com/the-hundred/">The Hundred</a></sub>
</p>

Mitts самостоятельно планирует воркспейс и вызывает `rustc` напрямую. Каждое
действие компиляции получает ключ, полученный из всех его входных данных. Результат сохраняется
один раз в общесистемном неизменяемом хранилище и восстанавливается в каждый воркспейс,
которому он необходим, между проектами, worktree и ветками.

Если входные данные не могут быть учтены, действие пересобирается, а не угадывается.

## Проблема

Кэш сборки Cargo находится в каталоге `target/` каждого воркспейса. Все,
что создает новый `target/`, начинает с нуля:

- второй чекаут или `git worktree` того же репозитория,
- переключение на ветку, изменяющую `Cargo.lock`, с последующим переключением обратно,
- другой проект, зависящий от тех же крейтов с теми же фичами,
- параллельные агенты разработки, каждый из которых работает в собственном worktree.

Один и тот же `serde`, `syn` или `tokio` компилируется снова и снова, и каждая копия
занимает место на диске.

Обычные обходные пути имеют существенные недостатки:

- **Общий `CARGO_TARGET_DIR`** сериализует сборки за одной блокировкой, а
  проекты с разными наборами фичей перезаписывают артефакты друг друга.
- **Обертка компилятора, такая как sccache**, видит по одному вызову `rustc` за раз. Ее
  ключ зависит от абсолютных путей, если они не нормализованы, а крейты,
  вызывающие линковщик (`bin`, `proc-macro`, `dylib`), не кэшируются. Cargo по-прежнему
  планирует сборку и запускает каждый build-скрипт.

Mitts идет другим путем: он заменяет исполнитель Cargo, а не компилятор.
Он видит весь граф единиц компиляции, поэтому может вычислять ключ каждой единицы на основе ключей ее зависимостей,
кэшировать единицы компоновки и выполнения build-скриптов, а также позволять нескольким сборкам безопасно
разделять одно хранилище.

## Основные возможности

- **Повторное использование между воркспейсами.** Одно хранилище на машину. Зависимость, скомпилированная для
  одного чекаута, восстанавливается в следующий с теми же входными данными.
- **Свои крейты остаются в `target/`.** Члены воркспейса и path-зависимости
  хранятся в хранилище внутри target-каталога, по одной версии каждого: сборка без
  изменений восстанавливает их, правка заменяет, `mitts clean` удаляет.
  `MITTS_SHARE_WORKSPACE_CRATES=1` кладёт их и в общее хранилище, тогда второй
  worktree того же коммита их переиспользует.
- **Полные ключи.** Тулчейн, таргет, профиль, флаги, фичи,
  содержимое исходников, ключи зависимостей и отслеживаемое окружение. Неизвестные входные данные означают
  пересборку.
- **Манифесты Cargo остаются контрактом.** Никаких новых манифестов, никакого второго локфайла.
  Процессы сборки, тестирования, линтинга, покрытия и формирования архива исходников для релиза в этом репозитории работают
  через Mitts; они не вызывают CLI Cargo. Внешняя совместимость с Cargo
  остается доступной для пользователей.
- **Единицы компоновки и build-скрипты кэшируются.** Исполняемые файлы, тесты, proc-макросы
  и выполнения build-скриптов получают ключи и сохраняются, а не только `rlib`.
- **Параллельные сборки взаимодействуют.** Блокировки на уровне ключей: два терминала или worktree,
  которым требуется одна и та же зависимость, компилируют ее один раз. Один jobserver ограничивает
  параллелизм для всех процессов Mitts на машине.
- **Безопасное совместное использование.** Объекты хранилища неизменяемы: публикуются атомарно, хранятся
  только для чтения и восстанавливаются через reflink или копирование. `MITTS_VERIFY_RESTORE=1` повторно вычисляет хэш каждого
  объекта перед его восстановлением (по умолчанию хранилищу оказывается доверие, что экономит одно чтение
  каждого восстанавливаемого байта). Если файловая система не поддерживает reflink, восстановление создает жесткую ссылку (hardlink)
  объекта хранилища, доступного только для чтения, в `target/` вместо копирования его байтов: разделяемый inode
  сохраняет права `0o444` (`0o555` для исполняемых файлов), индекс целевого каталога отклоняет ссылку, получившую
  биты записи, а Mitts заменяет файлы воркспейса исключительно путем переименования. Никаких доступных для записи
  ссылок на объекты хранилища. `MITTS_STORE_HARDLINKS=0` сохраняет приватные копии для воркспейсов,
  в которые другие инструменты пишут на месте.
- **Подготовка воркспейса без копирования.** Внутриворкспейсные псевдонимы библиотек, вторичные исполняемые файлы
  и атомарная подготовка единиц используют жесткие ссылки внутри воркспейса и продвижение переименованием без
  копирования байтов. Когда `MITTS_CACHE_DIR` и `target/` воркспейса находятся на одном и том же
  томе файловой системы, операции продвижения работают без копирования байтов; между отдельными
  точками монтирования они прозрачно переключаются на безопасное копирование.
- **Быстрый путь при отсутствии изменений.** Неизмененный воркспейс пропускает планирование и вычисление ключей.
- **Единый CLI.** `build`, `run`, `check`, `clippy`, `fmt`, `test` (включая доктесты),
  `coverage`, `explain`, `fetch`, `gc`, `clean`.

<a id="quick-start"></a>
## Быстрый старт

Установите последний подписанный нативный релиз:

```sh
curl -fsSL https://mittsbuild.com/install.sh | sh
```

В Windows (x86-64, PowerShell; начиная с 0.5.0):

```powershell
irm https://mittsbuild.com/install.ps1 | iex
```

Чтобы собрать из исходного чекаута, сначала установите последний выпущенный Mitts, затем используйте
Mitts для сборки чекаута:

```sh
git clone https://github.com/alex09x/mitts
cd mitts
mitts build --release
MITTS_JOBS=2 mitts build     # limit concurrent native build units
install -m755 target/release/mitts "$HOME/.cargo/bin/mitts"
```

Затем запускайте его внутри любого воркспейса Cargo:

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

Есть и все остальные команды Cargo, с теми же параметрами и выводом:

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

Полный список и немногие отличия от Cargo — в [docs/cargo-commands.md](https://github.com/alex09x/mitts/blob/main/docs/cargo-commands.md).

Для проектов в Git упаковка требует чистого репозитория, если не указан `--allow-dirty`. Шаблоны `include` в манифесте могут выбирать игнорируемые файлы; вложенные пакеты рабочей области и каталоги по символическим ссылкам пока не поддерживаются. `mitts publish` публикует на crates.io или в другой реестр через `--registry` и берёт токен из `CARGO_REGISTRY_TOKEN`, `mitts login` или `--token`.

Mitts записывает результаты сборки в стандартные каталоги Cargo `target/debug/` и `target/release/`.
`CARGO_TARGET_DIR` и `--target-dir` задают другой корневой каталог для вывода.
Его общий кэш расположен отдельно
(`--cache-dir`, иначе `$MITTS_CACHE_DIR`, иначе `$XDG_CACHE_HOME/mitts`, иначе
`~/.cache/mitts`). Хранилище артефактов, кэш действий, блокировки, jobserver, хранилище
исходников, git-зеркала и кэш индексов находятся под этим единым корнем.

Git-зависимости, публичные или приватные, клонируются самим Mitts с помощью системного
`git`, поэтому ваши SSH-ключи, ssh-agent, хелперы учетных данных и `GIT_SSH_COMMAND` применяются
точно так же, как и в командной строке; интерактивные запросы отключены, поэтому при отсутствии учетных данных
происходит ошибка вместо зависания. Ничто не проходит через Cargo. Чекаут, уже
выполненный Cargo в `~/.cargo/git/checkouts`, используется повторно вместо повторного клонирования.

Любой другой способ, которым Cargo получает крейт, работает точно так же, из той же конфигурации:

- **Альтернативные реестры**: `[registries.<name>] index = "sparse+https://…"`
  и `registry = "<name>"` у зависимости. Токены поступают от поставщиков
  учетных данных Cargo в порядке Cargo: `cargo:token` (окружение и
  `credentials.toml`), `cargo:macos-keychain`, `cargo:libsecret`,
  `cargo:token-from-stdout <command>`, а также плагины, такие как
  `cargo-credential-1password`, через протокол поставщиков учетных данных,
  настроенный параметрами `[registry] global-credential-providers`,
  `[registries.<name>] credential-provider` и `[credential-alias]`. Реестр,
  чей `config.json` указывает `auth-required`, завершается с понятным сообщением, если ни у одного
  поставщика нет токена. Реестры с git-индексом отклоняются: используйте протокол
  sparse.
- **Зеркала**: `[source.crates-io] replace-with = "<name>"` с
  `[source.<name>] registry = "sparse+https://…"`. Байты поступают из зеркала,
  `Cargo.lock` продолжает указывать crates.io, в точности так, как это записывает Cargo.
- **Вендоренные исходники**: `[source.vendored-sources] directory = "vendor"` из
  `cargo vendor`. Пакеты проверяются по их файлу `.cargo-checksum.json`
  и копируются в хранилище; ничто не обращается к сети, включая
  git-пакеты. При отсутствии локфайла каталог vendor служит индексом.
- **`[patch]`**: `[patch.crates-io] foo = { path = … }` или `{ git = … }`
  заменяет пакет реестра; при отсутствии локфайла замена
  разрешается и фиксируется, и она должна удовлетворять требованию, как и в Cargo.

Секция `[env]` в конфигурации Cargo применяется к rustc, build-скриптам и программам,
которые запускают `mitts run` и `mitts test`, с соблюдением правил Cargo `force` и `relative`;
конфигурационные файлы являются входными данными, поэтому измененное значение пересобирает то, что его прочитало.

При отсутствии `Cargo.lock` Mitts формирует его так же, как Cargo: наивысшая
неотозванная (non-yanked) версия для каждого требования, распространение фичей по ребрам графа,
включение опциональной зависимости только тогда, когда фича активирует ее, одна версия на
диапазон совместимости. В результате получается локфайл, который Cargo принимает как свой собственный.

### GitHub Actions

Этот репозиторий — ещё и GitHub Action, **Setup Mitts**: он ставит проверенный релиз Mitts (архив сверяется с опубликованными суммами SHA-256) и восстанавливает кэш сборки Mitts; `alex09x/mitts/save` в конце job чистит и сохраняет его. Linux x86-64 и ARM64, macOS на Apple Silicon, Windows x86-64.

```yaml
steps:
  - uses: actions/checkout@v4
  - uses: dtolnay/rust-toolchain@stable
  - uses: alex09x/mitts@v0
  - run: mitts test
  - uses: alex09x/mitts/save@v0
    if: always()
```

Входы, выходы, ключ кэша и ограничения: [docs/github-action.md](https://github.com/alex09x/mitts/blob/main/docs/github-action.md).
Страница в GitHub Marketplace: [Setup Mitts](https://github.com/marketplace/actions/setup-mitts).

<a id="how-it-works"></a>
## Как это работает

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

Ключ единицы включает **ключи** ее зависимостей, а не их выходные байты, поэтому
изменение где-либо ниже единицы изменяет ее ключ. Build-скрипты выполняются в промежуточном
каталоге (staging directory); их директивы (`rustc-cfg`, `rustc-link-*`, `rustc-env`, …) входят
в ключ единицы, которую они настраивают, а их объявления `rerun-if-*` определяют,
когда кэшированный запуск может быть использован повторно.

После успешной сборки Mitts сохраняет снимок воркспейса. Если ничто
в нем не изменилось, следующая сборка сразу переходит к результату. Любое несовпадение приводит к возврату
к полной сборке с вычислением ключей, поэтому быстрый путь никогда не пропускает работу, которую
выполнил бы протокол.

Полный протокол — вывод ключей, блокировки, build-скрипты, быстрый путь,
структура хранилища и сборка мусора — описан в
[docs/architecture.md](https://github.com/alex09x/mitts/blob/main/docs/architecture.md).

<a id="architecture"></a>
## Архитектура

Mitts представляет собой независимое от языка ядро с языковыми адаптерами поверх него. Ядро ничего
не знает о Cargo; адаптер Rust преобразует воркспейс Cargo в действия
с ключами.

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

| Путь | Что там находится |
| --- | --- |
| `src/cli/` | Обработчики команд: `build`, `test`, `clippy`, `explain`, … |
| `src/adapter/rust/` | Семантика Cargo: манифесты, локфайл, sparse-индекс, разрешение фичей, планирование единиц, ключи действий, исполнитель DAG, build-скрипты, доктесты |
| `src/adapter/c/` | Экспериментальный адаптер C/C++ на том же хранилище |
| `src/core/` | Независимое от языка хранилище (`cas.rs`), кэш действий, блокировки, jobserver, быстрый путь (`build_lock*.rs`), сборщик мусора (GC), reflinks |
| `docs/` | [Протокол](https://github.com/alex09x/mitts/blob/main/docs/architecture.md), [архитектурные решения](https://github.com/alex09x/mitts/blob/main/docs/decisions), [сценарии](https://github.com/alex09x/mitts/blob/main/docs/scenarios) |
| `tests/` | Интеграционные тесты, включая тесты на паритет с Cargo и инвалидацию кэша |
| `scripts/` | Инструменты бенчмаркинга и аудита |
| `fixtures/` | Минимальные проекты Rust и C, используемые тестами |

## Что инвалидирует кэш

Попадание в кэш требует совпадения каждого входного параметра ниже. Если Mitts не может видеть
входной параметр, он не использует результат повторно.

| Входной параметр | Отслеживается как |
| --- | --- |
| Тулчейн | вывод `rustc -vV` |
| Таргет и профиль | целевой triple, настройки профиля, `RUSTFLAGS` и флаги rustflags из конфигурации Cargo |
| Фичи | разрешенный набор фичей единицы (resolver 1 или 2, как в Cargo) |
| Исходники | хэши содержимого файлов пакета и каждого файла, о чтении которого сообщает rustc (`include_str!`, `include_bytes!`, модули) |
| Зависимости | ключи действий всех единиц зависимостей |
| Окружение | соответствующие настройки `CARGO_*` и `RUST_*`, а также переменные, считываемые через `env!` / `option_env!`, с явной записью `<unset>` |
| Конфигурация Cargo | файлы `.cargo/config(.toml)`, которые прочитал бы Cargo |
| Build-скрипты | их директивы, `OUT_DIR`, содержимое путей `rerun-if-changed` и названных ими статических библиотек, а также значения переменных `rerun-if-env-changed` |

Настроенные программы `rustc-wrapper` и `rustc-workspace-wrapper` вызываются для
компиляции. Поскольку произвольная обертка может зависеть от неотслеживаемых входных данных, Mitts
отключает повторное использование кэша действий и кэша build-скриптов при активности любой из этих оберток.
Это может замедлить такие сборки.

Некоторые proc-макросы читают файлы из вашего пакета во время своего раскрытия: `sqlx` сверяет
запросы с каталогом `.sqlx/`, `askama` компилирует `templates/`, `rust-embed` и
`include_dir` встраивают целые каталоги. rustc узнает о таких чтениях только тогда,
когда макрос регистрирует их, поэтому объявляйте такие крейты в корневом `Cargo.toml`:

```toml
[workspace.metadata.mitts]          # [package.metadata.mitts] in a single crate
impure-proc-macros = ["sqlx", "askama", "rust-embed"]
```

Крейты, зависящие от указанного макроса, получают ключи по каждому файлу в их пакете
и по их абсолютному пути: отредактированный шаблон приводит к их пересборке, а другой
чекаут никогда не использует их повторно. Любой другой макрос считается чистым (pure), а зависящие
от него единицы разделяются между worktree. Указывайте крейт, от которого вы зависите;
крейт макроса, который он подтягивает (`sqlx-macros`), тоже работает.

## Сравнение

Качественное сравнение того, как каждый инструмент повторно использует проделанную работу. Это не
заявление о производительности.

| | Cargo | Cargo + sccache | Mitts |
| --- | --- | --- | --- |
| Читает `Cargo.toml` / `Cargo.lock` как есть | да | да | да |
| Повторное использование между воркспейсами и worktree | нет (на `target/`) | да, на каждый вызов `rustc` | да, на единицу компиляции |
| Ключ зависит от пути чекаута | — | да, если не нормализован | нет для крейтов реестра; для крейтов воркспейса только если они не подходят под условия |
| Кэширует единицы `bin`, тестов и `proc-macro` | — | нет | да |
| Кэширует запуски build-скриптов | нет | нет | да |
| Одновременная сборка одной зависимости | ожидание на блокировке `target/` | оба могут компилировать при промахе | один компилирует, второй использует повторно |
| Удаленный / командный кэш | нет | да (S3, GCS, Redis, …) | [S3](https://github.com/alex09x/mitts/blob/main/docs/s3-cache.md) (по выбору) |
| Windows | да | да | да (x86-64 MSVC) |

Bazel и Buck2 решают более масштабную задачу — герметичные многоязычные сборки с
удаленным выполнением, — но требуют собственных файлов сборки вместо `Cargo.toml`.

<a id="limitations"></a>
## Ограничения

Mitts находится в статусе предварительного релиза (pre-release). Учитывайте следующее, прежде чем полагаться на него:

- По умолчанию S3 выключен. Давайте права на запись только доверенным сборочным машинам. При сборке через CMake в бакет могут попасть бинарные файлы и сообщения компилятора.
- Если чтение `env!` невозможно отследить, Mitts пересобирает крейт. Причину покажет `mitts explain`. Для общего кэша локальных крейтов включите `MITTS_SHARE_WORKSPACE_CRATES=1`.
- **Крейты воркспейса между чекаутами.** Ваши собственные крейты используются повторно между
  worktree только тогда, когда их ключ можно сделать независимым от пути (нет
  чтений `CARGO_MANIFEST_DIR` / `CARGO_MANIFEST_PATH`, нет build-скрипта, нет объявленных нечистых proc-макросов).
  В противном случае ключ включает абсолютный путь. На macOS отладочные символы линковщика (debug stabs)
  записываются относительно воркспейса (`-oso_prefix`), поэтому скомпонованные
  бинарные файлы также разделяются; запускайте отладчик в корне воркспейса, чтобы
  он мог найти объектные файлы зависимостей. Файлы ваших собственных крейтов пока не
  записываются: backtrace в macOS показывает их функции без файла и строки.
- **Макросы, читающие ваши файлы, объявляются вами.** Proc-макрос считается
  чистым, если проект не указывает его в списке (см. выше). Крейты, зависящие от объявленного макроса,
  отслеживают каждый файл в своем пакете; необъявленный макрос, который читает файл
  без регистрации его в rustc, может привести к устаревшему результату — в точности как
  в Cargo.
- **Build-скрипты не изолированы в песочнице (sandbox).** Скрипт, который читает файлы или переменные,
  не объявленные через `rerun-if-*`, может привести к устаревшему результату — в точности как в
  Cargo.
- **Неподдерживаемые возможности Cargo завершаются с явной ошибкой.** Например `--profile`, маски путей
  с подстановочными знаками в промежуточных каталогах в `workspace.members`. Mitts
  сообщает о них вместо угадывания.
- **Zero-copy в пределах одной файловой системы.** Продвижение единиц из промежуточного каталога (staging) без копирования требует,
  чтобы `MITTS_CACHE_DIR` и каталог `target/` воркспейса находились на одной
  файловой системе. При пересечении границ файловых систем происходит безопасный переход к стандартному копированию.

**Пока не используйте Mitts**, если вам нужен командный кэш или
стабильный релиз. В этих случаях надежным выбором остается Cargo, опционально со sccache.

<a id="performance"></a>
## Производительность

Измерено на Mitts `0.3.17` на корпусе из **100 проектов на Rust с открытым исходным кодом** на macOS (Apple M2 Ultra, APFS) и Linux ARM64 (XFS), а также **90** на Linux x86_64 (AMD Ryzen 9 9950X, XFS) в сравнении с чистым `cargo` и связкой `cargo` со `sccache` (`0.17.0`). Каждое значение — медиана по 3 прогонам с проверкой паритета по диагностике, кодам выхода и результатам тестов; все измеренные проекты остаются в общих итогах (`0`, `7` и `0` прогонов с пометкой шума), и ни одно число не завышает результат измерений: показатели базовых линий усекаются вниз, а значения Mitts округляются вверх ([ROADMAP M8](https://github.com/alex09x/mitts/blob/main/ROADMAP.md)). Полное исследование, данные по каждому проекту и методология опубликованы на [mittsbuild.com/the-hundred](https://mittsbuild.com/the-hundred/).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-light.svg" width="920" alt="Время сборки медианного проекта в шести сценариях: Cargo, Cargo + sccache и Mitts">
  </picture>
</p>

Каждая строка показывает время сборки медианного проекта (собственная медиана каждого инструмента по проектам, линейная шкала в каждой строке), а рядом указано число проектов, на которых Mitts завершился первым. На macOS медианный проект собирает свои 12 worktree за **32 s** с `cargo`, **31 s** с `cargo` + `sccache` и **3.8 s** с Mitts. При прогретом локальном хранилище второй чистый worktree занимает **1.7 s**, **1.6 s** и **79 ms**; переключение ветки — **627 ms**, **209 ms** и **27 ms**; повторная сборка без изменений — **100 ms**, **41 ms** и **9 ms**. В этих четырех сценариях Mitts приходит первым на 99–100 из 100 проектов (на 71 из 71 для второго worktree).

Где Mitts не выигрывает:

- **Холодная сборка, пустой кэш.** Чистый `cargo` завершается первым на 71 из 100 проектов на macOS (60 из 90 на Linux x86_64, 77 из 100 на Linux aarch64) с отрывом до 6.2 s на самых крупных из них, поскольку Mitts хеширует входные данные и наполняет пустое хранилище. Медианный проект занимает **1.7 s** с `cargo` и **2.0 s** с Mitts. При этом Mitts опережает холодный `sccache` (**2.4 s**, Mitts первый на 86 из 100).
- **Правка одного файла.** Медианный проект занимает **364 ms** с `cargo`, **596 ms** со `sccache` и **315 ms** с Mitts, причем Mitts приходит первым на 49 из 71 проекта против `cargo`. На остальных 22 проектах (21 из 64 на x86_64, 29 из 71 на aarch64) первым оказывается `cargo` — с преимуществом до 2.6 s на macOS и 8.6 s на x86_64, так как он переиспользует инкрементальную компиляцию `rustc` внутри крупного крейта, тогда как Mitts кэширует единицы на уровне целых крейтов.
- **Воспроизведение 10 коммитов** (нет на графике): паритетное распределение — Mitts первый на 58 из 100 проектов на macOS при близких медианах (**5.6 s** с `cargo`, **5.8 s** с Mitts).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-light.svg" width="920" alt="Сводные показатели параллельной сборки 12 worktree на 100 проектах Rust: время, CPU, запуски компилятора и запись на диск">
  </picture>
</p>

Параллельная сборка **12 worktree** на 4 коммитах по всем проектам, суммарные итоги по машинам:

| Машина | Время: `cargo` / `sccache` / Mitts | Вызовы `rustc`: `cargo` / Mitts | Записано на диск: `cargo` / Mitts |
|---|---|---|---|
| macOS, APFS, M2 Ultra (100 проектов) | 76 min / 73 min / **13 min** | 90,961 / **6,905** | 641 GB / **112 GB** |
| Linux x86_64, XFS, Ryzen 9 9950X (90 проектов) | 60 min / 52 min / **9 min** | 75,049 / **6,162** | 651 GB / **106 GB** |
| Linux aarch64, XFS (100 проектов) | 78 min / 76 min / **22 min** | 90,544 / **7,348** | 743 GB / **121 GB** |

Процессорное время (CPU) на macOS снижается с **20.3 h** (`cargo`) и **8.0 h** (`sccache`) до **2.7 h**. На машине x86_64 измерено 90 проектов, а не 100: десять проектов отсутствуют в этом прогоне (similar, smallvec, smol, syntect, tealdeer, tera, textwrap, tokei, tower-http, xh), причина не зафиксирована.


## Статус

| Область | Состояние |
| --- | --- |
| Чтение `Cargo.toml` / `Cargo.lock`, разрешение через sparse-индекс | готово |
| Разрешение фичей (resolver 1 и 2) | готово |
| Параллельный загрузчик и глобальное хранилище исходников | готово |
| Нативный исполнитель DAG, конвейерный `rustc`, jobserver | готово |
| Контентно-адресуемое хранилище и кэш действий | готово |
| Выполнение и кэширование build-скриптов | готово |
| Быстрый путь при отсутствии изменений (no-op) | готово |
| `check`, `clippy`, `fmt`, `test` (вкл. доктесты), `coverage` | готово |
| Консервативный GC с квотами | готово |
| Адаптер C/C++ на том же хранилище | экспериментально |
| [`mitts cmake build`](https://github.com/alex09x/mitts/blob/main/docs/cmake.md) (Linux) | экспериментально |
| Независимые от пути ключи для крейтов воркспейса | частично |
| Воспроизводимое исследование бенчмарков | готово |
| Удаленный / командный кэш | [S3](https://github.com/alex09x/mitts/blob/main/docs/s3-cache.md) (по выбору) |
| Windows (x86-64 MSVC) | готово, бинарники с 0.5.0 |
| Кросс-компиляция (`--target`) | готово |

Этапы и свидетельства реализации: [ROADMAP.md](https://github.com/alex09x/mitts/blob/main/ROADMAP.md).

## Часто задаваемые вопросы (FAQ)

**Заменяет ли Mitts Cargo?**
Mitts читает существующие манифесты и локфайлы Cargo и обеспечивает рабочий
процесс сборки и тестирования Rust для этого проекта. Его собственные процессы CI и релизов используют Mitts
без вызова Cargo. Cargo остается доступным для внешних пользователей, которым он необходим.

**Могу ли я использовать его в CI?**
Да. У каждого раннера есть локальный кэш. Через закрытый бакет S3 раннеры могут обмениваться совместимыми результатами сборки.

**Будет ли он конфликтовать с rust-analyzer или существующими результатами Cargo?**
Mitts использует те же стандартные пути вывода, что и Cargo. Его общее хранилище артефактов остается
отдельным, а `mitts clean` удаляет целевой каталог так же, как `cargo clean`, дожидаясь идущей сборки Cargo; общее хранилище не затрагивается.

**Где находится кэш и как его очистить?**
Параметр `--cache-dir`, иначе `$MITTS_CACHE_DIR`, `$XDG_CACHE_HOME/mitts` или
`~/.cache/mitts`; все, что кэширует Mitts, находится под этим единым корнем. Используйте
`mitts gc` для очистки в пределах квот; удаление каталога также безопасно, когда
сборка не выполняется.

**Почему единица не была закэширована?**
Запустите `mitts explain`. Команда выведет список всех единиц и причину, по которой каждая
подходит или не подходит для кэширования.

## Правила проектирования

- Поддерживать оркестрацию сборки и кэширования независимой от языка. Языковая семантика находится
  в адаптерах; Rust — первый из них.
- Для попадания в кэш требуются полные, отслеживаемые входные данные. Неизвестные входные данные считаются
  изменившимися.
- Общие артефакты неизменяемы и проверяются перед использованием. Изменяемое состояние остается
  в каждом воркспейсе. Никаких жестких ссылок на доступные для записи файлы, никаких манипуляций со временем изменения файлов.
- Очистка никогда не затрагивает артефакты активной сборки.

Правила для участников и агентов: [AGENTS.md](https://github.com/alex09x/mitts/blob/main/AGENTS.md).
Архитектурные решения: [docs/decisions](https://github.com/alex09x/mitts/blob/main/docs/decisions).

## Автор

[Alexander Panasenko](https://prod.codes/about/) · alex@prod.codes ·
[mittsbuild.com](https://mittsbuild.com)

## Цитирование

Чтобы сослаться на Mitts, используйте архивированный релиз. Концептуальный DOI [10.5281/zenodo.24030067](https://doi.org/10.5281/zenodo.24030067) всегда ведёт к последней версии; DOI версии 0.6.9 — [10.5281/zenodo.25578614](https://doi.org/10.5281/zenodo.25578614). Кнопка GitHub «Cite this repository» читает [CITATION.cff](https://github.com/alex09x/mitts/blob/main/CITATION.cff).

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

## Участие в разработке

Сообщения об ошибках и pull request'ы приветствуются. В [CONTRIBUTING.md](https://github.com/alex09x/mitts/blob/main/CONTRIBUTING.md) (на английском) описано, как сообщить об ошибке, как собрать и протестировать проект с помощью Mitts и с чего начать ([good first issues](https://github.com/alex09x/mitts/labels/good%20first%20issue)).

## Лицензия

Двойная лицензия под [MIT](https://github.com/alex09x/mitts/blob/main/LICENSE-MIT) ИЛИ [Apache-2.0](https://github.com/alex09x/mitts/blob/main/LICENSE-APACHE), по вашему выбору.
