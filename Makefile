# What each command does is listed in CLAUDE.md.
.PHONY: setup dev check lint quick format test e2e e2e-deploy e2e-browser api dashboard-check dashboard-format site-check sdk-check saml-install saml-check terraform-check

HAS_DASHBOARD := $(wildcard dashboard/package.json)
# `cargo fmt` misses the areas' files, because the compiler finds them by itself.
RUST_FILES := git ls-files -co --exclude-standard '*.rs'
HAS_SITE := $(wildcard site/package.json)
HAS_SAML := $(wildcard helpers/saml/package.json)
HAS_SDK := $(wildcard sdk/package.json)

setup:
	rustup show active-toolchain || rustup toolchain install
	docker pull -q postgres:17-alpine
ifneq ($(HAS_DASHBOARD),)
	npm --prefix dashboard ci
endif
	npm --prefix tests/e2e ci
ifneq ($(HAS_SITE),)
	npm --prefix site ci
endif
ifneq ($(HAS_SDK),)
	npm --prefix sdk ci
endif
	$(MAKE) saml-install

dev:
	scripts/dev.sh

# A test fails if the saved description is out of date.
api:
	mkdir -p dashboard/src/api
	cargo run -q -p podnest-server -- api-description > target/openapi.json
	mv target/openapi.json dashboard/src/api/openapi.json

check: lint test

# Everything in `check` but the tests of the Rust code.
lint: quick
	cargo clippy --workspace --all-targets -- -D warnings
	$(MAKE) dashboard-check
	$(MAKE) site-check
	$(MAKE) saml-check
	$(MAKE) sdk-check
	$(MAKE) terraform-check

# Nothing here compiles. BASE and PR_TITLE are set for pull requests by .github/workflows/check.yml.
quick: dashboard-format
	$(RUST_FILES) | xargs rustfmt --edition 2024 --check
	scripts/check-shared.test.sh
	scripts/template-names.test.sh
ifdef BASE
	git diff --name-only "$(BASE)...HEAD" | scripts/check-shared.sh "$$PR_TITLE"
endif

format:
	$(RUST_FILES) | xargs rustfmt --edition 2024
ifneq ($(HAS_DASHBOARD),)
	npm --prefix dashboard run format
endif

test:
	scripts/test.sh

e2e: e2e-deploy e2e-browser

e2e-deploy:
	npm --prefix dashboard run build
	cargo build -p podnest-server
	scripts/test.sh -p podnest-server --test first_deploy -- --ignored

e2e-browser: saml-install
	npm --prefix dashboard run build
	cargo build -p podnest-server
	npm --prefix tests/e2e run check
	npm --prefix tests/e2e test
ifneq ($(HAS_SAML),)
	npm --prefix helpers/saml run test:provider
endif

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

# The SDK's types are made from the API description here, so they cannot fall behind it.
sdk-check:
ifneq ($(HAS_SDK),)
	npm --prefix sdk ci
	npm --prefix sdk run check
endif

saml-install:
ifneq ($(HAS_SAML),)
	npm --prefix helpers/saml ci --ignore-scripts
endif

saml-check: saml-install
ifneq ($(HAS_SAML),)
	npm --prefix helpers/saml run check
	npm --prefix helpers/saml test
endif

# Go does not notice when openapi.json changes, so it must not use an old result.
terraform-check:
ifneq ($(shell command -v go),)
	cd terraform && go vet ./... && go test -count=1 ./...
else
	@echo "terraform: SKIPPED, its tests did not run because Go is not installed"
endif
