# Self-contained viewer: Caddy + web/ + data/. Built by `make archive`; the dev setup (compose.yaml) mounts them instead.
FROM caddy:2-alpine
COPY Caddyfile /etc/caddy/Caddyfile
COPY web /srv/web
COPY data /srv/data
EXPOSE 8090
