FROM node:16.20.2-bullseye-slim AS node
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund && node node_modules/electron/install.js

FROM golang:1.26.11-bookworm
WORKDIR /app
RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources \
    && apt-get update && apt-get install -y --no-install-recommends \
        iproute2 util-linux libasound2 libgbm1 libgtk-3-0 libnss3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 runner

# Build SQLite for the Linux Electron ABI, independently of the host's node_modules.
COPY --from=node /usr/local/ /usr/local/
COPY --from=node /app/ /app/
COPY scripts/*better-sqlite3*.js scripts/
RUN npm run better-sqlite3:rebuild
ENV PLAYWRIGHT_BROWSERS_PATH=/opt/ms-playwright
RUN npx --no-install playwright install --with-deps chromium \
    && rm -rf /var/lib/apt/lists/* \
    && chown runner /app /app/node_modules

# Populate both Go caches before starting the offline test container.
USER runner
ENV GOPATH=/home/runner/go
COPY scripts/e2e-support/gobgp/ scripts/e2e-support/gobgp/
RUN cd scripts/e2e-support/gobgp && go build -mod=readonly ./cmd/...

# Limit the source snapshot to the files listed in bgp.Dockerfile.dockerignore.
COPY . .
ENTRYPOINT ["node", "test/integration/run-bgp.js"]
