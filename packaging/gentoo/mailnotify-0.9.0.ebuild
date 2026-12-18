# Скелет ebuild для mailnotify — Gentoo.
#
# КУДА ПОЛОЖИТЬ: ebuild не берётся из произвольных каталогов — файл кладётся
# в свой overlay Portage. Пример: каталог overlay /usr/local/overlay со
# структурой app-misc/mailnotify/mailnotify-0.9.0.ebuild (+ repos.conf или
# layman/extempkg для подключения). Категорию выберите сами (здесь —
# app-misc; можно, например, app-mail, если появится такая категория).
#
# TODO (решения мейнтейнера):
#  1. Песочница Portage и сеть для cargo: cargo при сборке качает крейты с
#     crates.io. У Portage есть опциональная фича FEATURES=network-sandbox
#     (изолирует фазы сборки от сети — Gentoo Wiki, FEATURES; по умолчанию
#     НЕ включена), но профили/мейнтейнеры могут её включать. Каноничные
#     решения: eclass cargo из gentoo (переменная CRATES → CARGO_CRATE_URIS
#     в SRC_URI + ECARGO_VENDOR + offline-конфиг — eclass/cargo.eclass) либо
#     vendoring (cargo vendor + CARGO_HOME + source replacement в
#     .cargo/config.toml). Здесь оставлен прямой cargo build — работает,
#     когда сеть в build-окружении доступна.
#  2. KEYWORDS: ~amd64 ~arm64 — после тестирования стабилизировать (убрать ~).
#  3. dev-lang/rust слотуется по версии тулчейна (в rust-ebuild
#     SLOT="${PV%%_*}", т.е. PV без _pN/beta-суффикса); MSRV проекта — 1.88
#     (rust-version в Cargo.toml). Альтернатива — dev-lang/rust-bin
#     (бинарная сборка тулчейна).
#  4. Фазы src_test нет — при желании добавьте её с cargo test --locked
#     (юнит-тесты проекта; см. check() в packaging/alpine/APKBUILD).
#  5. Перед emerge из overlay нужен сгенерированный digest-файл: `ebuild
#     mailnotify-0.9.0.ebuild manifest`. Portage без него откажется ставить
#     пакет (fail-safe: проверка целостности дистрибутива из SRC_URI).
#  6. musl-профили Gentoo: Cargo.toml включает vendored openssl
#     АВТОМАТИЧЕСКИ на musl-хостах (cfg(target_env = "musl")) — тогда нужен
#     dev-lang/perl в BDEPEND (perl Configure при компиляции OpenSSL из
#     исходников), а бинарь получается полностью статическим (dev-libs/openssl
#     в DEPEND не нужен). Данный скелет написан для glibc-профиля
#     (системный OpenSSL).

EAPI=8

DESCRIPTION="Open-source IMAP daemon that pushes mail notifications to your own Telegram bot"
HOMEPAGE="https://github.com/vampiresurviv0r/mailnotify"
# Тар.gz тега v$PV распаковывается в mailnotify-$PV (codeload срезает ведущий
# v) — совпадает с дефолтным S=${WORKDIR}/${P}.
SRC_URI="https://github.com/vampiresurviv0r/mailnotify/archive/refs/tags/v${PV}.tar.gz -> ${P}.tar.gz"

LICENSE="MIT"
SLOT="0"
KEYWORDS="~amd64 ~arm64"

# rust (rustc + cargo через eselect-rust) — на время сборки; MSRV ≥ 1.88.
BDEPEND=">=dev-lang/rust-1.88"
# Системный OpenSSL (imap → native-tls → openssl-sys); слот :0=.
DEPEND="dev-libs/openssl:0="
RDEPEND="${DEPEND}"

src_compile() {
	cargo build --release --locked || die
}

src_install() {
	dobin target/release/mailnotify

	# openrc-скрипт (Alpine/Gentoo/Artix с openrc): /etc/init.d + включение
	# через rc-update add mailnotify default. В репозитории скрипт хранится
	# как 644 (Windows не выставляет execute-бит) — в образ ставим 755.
	# TODO: идиоматичнее — newinitd/doinitd (Gentoo devmanual, "Init
	# scripts"): они ставят скрипт в /etc/init.d и выставляют execute-бит
	# сами. Здесь оставлен явный insinto+doins+fperms (альтернативу не
	# верифицировали — механизм сознательно не переделываем).
	# В command зашит путь ручного монтажа (/usr/local/bin/mailnotify), а
	# dobin кладёт бинарь в /usr/bin/mailnotify — подменяем путь в копии
	# (${T}) через sed, иначе сервис укажет на несуществующий файл.
	sed 's|/usr/local/bin/mailnotify|/usr/bin/mailnotify|' \
		packaging/openrc/mailnotify > "${T}/mailnotify" || die
	insinto /etc/init.d
	doins "${T}/mailnotify"
	fperms 755 /etc/init.d/mailnotify

	dodoc README.md LICENSE
}
