# What each command does is listed in CLAUDE.md.
.PHONY: setup dev check quick test e2e api dashboard-check dashboard-format site-check

HAS_DASHBOARD := $(wildcard dashboard/package.json)
HAS_SITE := $(wildcard site/package.json)

setup:
	rustup show active-toolchain || rustup toolchain install
	docker pull -q postgres:17-alpine
ifneq ($(HAS_DASHBOARD),)
	npm --prefix dashboard ci
endif
ifneq ($(HAS_SITE),)
	npm --prefix site ci
endif

dev api:
	@echo "make $@: not built yet, see docs/plans/foundation.md" >&2; exit 1

check: quick
	cargo clippy --workspace --all-targets -- -D warnings
	$(MAKE) test
	$(MAKE) dashboard-check
	$(MAKE) site-check

# Nothing here compiles. BASE and PR_TITLE are set for pull requests by .github/workflows/check.yml.
quick: dashboard-format
	cargo fmt --all --check
	scripts/check-shared.test.sh
ifdef BASE
	git diff --name-only "$(BASE)...HEAD" | scripts/check-shared.sh "$$PR_TITLE"
endif

test:
	scripts/test.sh

e2e:
	@echo "e2e: there are no tests of the whole system yet"

dashboard-format:
ifneq ($(HAS_DASHBOARD),)
	npm --prefix dashboard run format:check
else
	@echo "dashboard: not built yet, nothing to check"
endif

dashboard-check:
ifneq ($(HAS_DASHBOARD),)
	npm --prefix dashboard run typecheck
	npm --prefix dashboard run lint
	npm --prefix dashboard test
endif

site-check:
ifneq ($(HAS_SITE),)
	cd site && npm ci && npm run check
endif
