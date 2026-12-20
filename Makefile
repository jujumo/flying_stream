# flying_stream: data preparation and viewer, both in Docker.
REGION ?= alpes_nord
PREP_ARGS ?=
export UID_GID := $(shell id -u):$(shell id -g)

.PHONY: prep up down logs test

# Prepare data/$(REGION)/ from the Volight and IGCZ corpora, the DEM tiles and the OSM layers
# (VLT_DIR, IGCZ_DIR, DEM_DIR, OSM_DIR; see compose.yaml). Example: make prep PREP_ARGS="--max-flights 20000"
prep:
	mkdir -p data
	docker compose --profile tools run --rm --build prep --region $(REGION) $(PREP_ARGS)

# Serve the viewer on http://<host>:$(PORT) (default 8090), on every interface (BIND).
up:
	mkdir -p data
	docker compose up -d web

down:
	docker compose down

logs:
	docker compose logs -f web

test:
	cd prep && cargo test --release
