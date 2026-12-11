# Скелет порта OpenBSD для mailnotify (каталог mail/mailnotify в дереве ports).
# Структура: Makefile + pkg/DESCR + pkg/PLIST (+ crates.inc со списком крейтов).
#
# ВНИМАНИЕ: это СКЕЛЕТ — перед сабмитом в ports проверьте:
#  1. crates.inc — MODCARGO_CRATES генерируется `make modcargo-gen-crates`
#     (из Cargo.lock; cargo-module(5)); плейсхолдер лежит рядом. Вендоринг —
#     devel/cargo-generate-vendor (добавляется автоматически в BUILD_DEPENDS);
#     MODCARGO_CRATES_BUILDDEP (по умолчанию Yes) патчит -sys-крайты (в т.ч.
#     openssl-sys) ради системных библиотек — на OpenBSD это OpenSSL/LibreSSL
#     в базе.
#  2. DIST_TUPLE — GitHub-архив тега v${V}: GitHub/codeload срезает ведущий v
#     (имя distfile/каталога архива — mailnotify-${V}); проверьте fetch
#     (`make fetch`) и каталог (`make extract`; WRKDIST по умолчанию
#     ${WRKDIR}/${DISTNAME}, DISTNAME выводится из DIST_TUPLE).
#  3. WANTLIB — заполните по реально бинарю (MODCARGO_WANTLIB + системные
#     библиотеки); сверьтесь с похожими Rust-портами в дереве.
#  4. Полная проверка: `make portcheck` + `make` + `make package` (PLIST
#     против содержимого пакета) + `make install`.

COMMENT =	"any mail to Telegram bot" connector: an IMAP daemon with notifications

V =		0.4.0
DIST_TUPLE +=	github vampiresurviv0r mailnotify v${V} .

CATEGORIES =	mail

HOMEPAGE =	https://github.com/vampiresurviv0r/mailnotify

# Перед сабмитом подставьте свой e-mail (или оставьте пустым).
MAINTAINER =	vampiresurviv0r <vampiresurviv0r@users.noreply.github.com>

# MIT (LICENSE входит в архив).
PERMIT_PACKAGE =	Yes

# Модуль devel/cargo: lang/rust и devel/cargo-generate-vendor добавляются
# автоматически; do-build/do-install определяются модулем (MODCARGO_BUILD/
# MODCARGO_INSTALL — по умолчанию Yes).
MODULES =		devel/cargo
CONFIGURE_STYLE =	cargo

# MSRV: rust в ports на старых релизах может отставать — проверьте
# `rustc --version` ≥ 1.88 (rust-version в Cargo.toml).

WANTLIB += ${MODCARGO_WANTLIB}

# Документация (post-install): README.md/LICENSE в share/doc/mailnotify
# (декларация — в pkg/PLIST).
post-install:
	${INSTALL_DATA_DIR} ${PREFIX}/share/doc/mailnotify
	${INSTALL_DATA} ${WRKSRC}/README.md ${PREFIX}/share/doc/mailnotify/README.md
	${INSTALL_DATA} ${WRKSRC}/LICENSE ${PREFIX}/share/doc/mailnotify/LICENSE

.include "crates.inc"
.include <bsd.port.mk>