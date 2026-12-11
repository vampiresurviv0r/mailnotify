# Скелет порта FreeBSD для mailnotify (каталог mail/ в дереве ports).
#
# ВНИМАНИЕ: это СКЕЛЕТ — перед сабмитом в FreeBSD ports проверьте:
#  1. distinfo — сгенерируйте `make makesum` (хеши реального архива тега).
#  2. Makefile.crates — CARGO_CRATES генерируется `make cargo-crates`
#     ( Mk/Uses/cargo.mk; файл подхватывается автоматически) — плейсхолдер
#     лежит рядом; список вручную не выдумывать.
#  3. WRKSRC — GitHub-архив тега v${DISTVERSION} распаковывается в
#     mailnotify-${DISTVERSION}/ (codeload срезает ведущий v) — сверьте с
#     фактическим каталогом (`make extract` + `ls ${WRKDIR}`).
#  4. do-install/PLIST_FILES — после `make stage` проверьте путь к бинарю
#     (при USES=cargo каталог target/ может отличаться от корневого в
#     репозитории) и `make check-plist`.
#  5. Полная проверка: `make makesum stage package check-plist` или
#     `poudriere testport`.

PORTNAME=	mailnotify
DISTVERSIONPREFIX=	v
DISTVERSION=	0.4.0
CATEGORIES=	mail

USE_GITHUB=	yes
GH_ACCOUNT=	vampiresurviv0r
GH_TAGNAME=	v${DISTVERSION}

# Перед сабмитом подставьте свой e-mail.
MAINTAINER=	vampiresurviv0r@users.noreply.github.com
COMMENT=	"any mail to Telegram bot" connector: an IMAP daemon with notifications
LICENSE=	MIT
LICENSE_FILE=	${WRKSRC}/LICENSE

USES=	cargo

# MSRV: rust в ports на старых релизах может отставать — при сборке проверьте
# `rustc --version` ≥ 1.88 (rust-version в Cargo.toml); при необходимости
# поставьте более свежий lang/rust.

# Для одного бинаря достаточно PLIST_FILES; доки — см. комментарий в
# do-install (PORTDOCS + записи в PLIST_FILES).
PLIST_FILES=	bin/mailnotify

do-install:
	${INSTALL_PROGRAM} ${WRKSRC}/target/release/${PORTNAME} ${STAGEDIR}${PREFIX}/bin/${PORTNAME}
	# Документацию (опционально): README.md/LICENSE в ${STAGEDIR}${DOCSDIR} +
	# PORTDOCS= README.md LICENSE и строки %%PORTDOCS%%%%DOCSDIR%%/... в
	# PLIST_FILES.

.include <bsd.port.mk>