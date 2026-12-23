# roostr.space: static files behind Caddy. app/scripts/ship-web.sh builds them first (app/web-dist);
# the build needs Odin and glonOdin beside this repository, which an image does not have.
FROM caddy:2-alpine
COPY app/web-dist /srv
COPY Caddyfile /etc/caddy/Caddyfile
