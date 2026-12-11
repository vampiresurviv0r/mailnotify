# $NetBSD$
#
# Скелет pkgsrc-порта для mailnotify (каталог mail/mailnotify в pkgsrc).
# Структура: Makefile + DESCR + PLIST + cargo-depends.mk + distinfo.
#
# Описание: открытый коннектор «any mail to Telegram bot»: демон на вашем
# компьютере следит за IMAP-ящиком любого провайдера (mail.ru, gmail,
# yandex, outlook или произвольный сервер) и шлёт уведомления о новых
# письмах в вашего собственного Telegram-бота (созданного через @BotFather).
#
# ВНИМАНИЕ: это СКЕЛЕТ — перед сабмитом в pkgsrc проверьте:
#  1. cargo-depends.mk — генерируется `make extract && make print-cargo-
#     depends > cargo-depends.mk` (pkgsrc guide, «Programming languages →
#     Rust»); плейсхолдер лежит рядом.
#  2. distinfo — хеши distfiles сгенерируйте инструментарием pkgsrc
#     (см. pkgsrc guide); плейсхолдер лежит рядом, хеши вручную не
#     выдумывать.
#  3. Fetch/каталог: GitHub-архив тега v0.4.0 — GitHub/codeload срезает
#     ведущий v (имя distfile/каталога архива — mailnotify-0.4.0; в
#     GITHUB_TAG тег передаётся с v); проверьте `bmake extract` и полную
#     сборку `bmake` (bmake).
#  4. MSRV: если в вашей ветке pkgsrc используется RUST_REQ — поставьте
#     значение из rust-version в Cargo.toml (1.88.0).
#  5. Полный прогон: `bmake` + `bmake package install`.

DISTNAME=	mailnotify-0.4.0
CATEGORIES=	mail

MASTER_SITES=	${MASTER_SITE_GITHUB:=vampiresurviv0r/}
GITHUB_TAG=	v${PKGVERSION_NOREV}

# Перед сабмитом подставьте свой e-mail.
MAINTAINER=	pkgsrc-users@NetBSD.org
HOMEPAGE=	https://github.com/vampiresurviv0r/mailnotify
COMMENT=	"any mail to Telegram bot" connector: an IMAP daemon with notifications
LICENSE=	mit

# RUST_REQ=	1.88.0	# MSRV (rust-version в Cargo.toml) — проверьте переменную в своей ветке

# do-build не нужен: его даёт ../../lang/rust/cargo.mk (cargo build --release).
INSTALLATION_DIRS=	bin share/doc/mailnotify

do-install:
	${INSTALL_PROGRAM} ${WRKSRC}/target/release/mailnotify ${DESTDIR}${PREFIX}/bin/mailnotify
	${INSTALL_DATA} ${WRKSRC}/README.md ${DESTDIR}${PREFIX}/share/doc/mailnotify/README.md
	${INSTALL_DATA} ${WRKSRC}/LICENSE ${DESTDIR}${PREFIX}/share/doc/mailnotify/LICENSE

.include "cargo-depends.mk"
.include "../../lang/rust/cargo.mk"
.include "../../mk/bsd.pkg.mk"