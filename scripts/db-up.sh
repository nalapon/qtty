#!/usr/bin/env bash
# Starts the development PostgreSQL in Docker: databases pagila and catalogo on
# 127.0.0.1:54329, password "qtty". Downloads pagila (pinned commit) into docker/initdb the
# first time; the container loads it on its first start.
#
#   scripts/db-up.sh               download if needed, start, wait until healthy
#   scripts/db-up.sh --files-only  only the download (CI runners without Docker load it with psql)
#   docker stop qtty-postgres-1    stop it; data stays in the qtty_pgdata volume
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
pagila="https://raw.githubusercontent.com/devrimgunduz/pagila/ce6e114236bb828e5ec0dc835f65f1bf1b9179f5"
for pair in "pagila-schema.sql:10-pagila-schema.sql" "pagila-data.sql:11-pagila-data.sql"; do
  remote="${pair%%:*}"
  local_file="$root/docker/initdb/${pair##*:}"
  if [[ ! -f "$local_file" ]]; then
    echo "Descargando $remote…"
    curl --fail --silent --show-error --location "$pagila/$remote" --output "$local_file.part"
    mv "$local_file.part" "$local_file"
  fi
done

[[ "${1:-}" == "--files-only" ]] && exit 0

echo "Arrancando PostgreSQL (la primera vez carga pagila y catalogo, tarda unos minutos)…"
container=qtty-postgres-1
if [[ "$(docker inspect --format '{{.State.Running}}' "$container" 2>/dev/null)" != "true" ]]; then
  if docker inspect "$container" >/dev/null 2>&1; then
    docker start "$container" >/dev/null
  else
    docker run --detach --name "$container" \
      --env POSTGRES_USER=postgres --env POSTGRES_PASSWORD=qtty --env POSTGRES_DB=pagila \
      --publish 127.0.0.1:54329:5432 \
      --mount "type=bind,source=$root/docker/initdb,target=/docker-entrypoint-initdb.d,readonly" \
      --volume qtty_pgdata:/var/lib/postgresql \
      --health-cmd "pg_isready -h 127.0.0.1 -U postgres -d pagila" \
      --health-interval 2s --health-timeout 3s --health-retries 300 \
      pgvector/pgvector:pg18 >/dev/null
  fi
fi

# TCP readiness: during initialization the server only listens on its socket.
for _ in $(seq 300); do
  state="$(docker inspect --format '{{.State.Status}} {{.State.Health.Status}}' "$container")"
  case "$state" in
    "running healthy") exit 0 ;;
    "running starting") sleep 2 ;;
    *) echo "PostgreSQL: $state. Mira docker logs $container" >&2; exit 1 ;;
  esac
done
echo "PostgreSQL no estuvo listo en 10 minutos. Mira docker logs $container" >&2
exit 1
