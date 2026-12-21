# flying_stream: data preparation and viewer, both in Docker.
REGION ?= alpes_nord
PORT ?= 8090
BIND ?= 0.0.0.0
# Name shown in the URL: this machine's name, or localhost when the server is bound to loopback only.
HOST ?= $(if $(filter 127.%,$(BIND)),localhost,$(shell hostname -f 2>/dev/null || hostname))
export PORT BIND
PREP_ARGS ?=
export UID_GID := $(shell id -u):$(shell id -g)

.PHONY: prep up down logs test archive

# Prepare data/$(REGION)/ from the Volight and IGCZ corpora, the DEM tiles and the OSM layers
# (VLT_DIR, IGCZ_DIR, DEM_DIR, OSM_DIR; see compose.yaml). Example: make prep PREP_ARGS="--max-flights 20000"
prep:
	mkdir -p data
	docker compose --profile tools run --rm --build prep --region $(REGION) $(PREP_ARGS)

# Serve the viewer on http://<host>:$(PORT) (default 8090), on every interface (BIND).
up:
	mkdir -p data
	docker compose up -d web
	@echo "Viewer: http://$(HOST):$(PORT)/"

# Self-contained image (viewer + data) saved to dist/flying_stream.tar.gz. On the server:
#   docker load -i flying_stream.tar.gz && docker run -d --restart unless-stopped -p 8090:8090 flying-stream
archive:
	docker build -t flying-stream .
	mkdir -p dist
	docker save flying-stream | gzip > dist/flying_stream.tar.gz
	@ls -lh dist/flying_stream.tar.gz

down:
	docker compose down

logs:
	docker compose logs -f web

test:
	cd prep && cargo test --release
