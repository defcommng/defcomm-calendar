FROM node:22-alpine AS builder
WORKDIR /app
RUN npm install --global pnpm@12.21.0
COPY package.json pnpm-workspace.yaml pnpm-lock.yaml ./
COPY apps/web/package.json apps/web/package.json
COPY packages/sdk/package.json packages/sdk/package.json
COPY packages/react-sdk/package.json packages/react-sdk/package.json
COPY packages/database/package.json packages/database/package.json
RUN pnpm install --frozen-lockfile --filter @defcomm/calendar-web
COPY apps/web apps/web
COPY docs docs
ARG NEXT_PUBLIC_API_URL
ENV NEXT_PUBLIC_API_URL=${NEXT_PUBLIC_API_URL}
WORKDIR /app/apps/web
RUN pnpm build

FROM node:22-alpine AS runner
RUN addgroup -S app && adduser -S -G app app
WORKDIR /app/apps/web
ENV NODE_ENV=production
ENV PORT=3000
ENV HOSTNAME=0.0.0.0
COPY --from=builder --chown=app:app /app/apps/web/.next ./.next
COPY --from=builder --chown=app:app /app/apps/web/package.json ./package.json
COPY --from=builder --chown=app:app /app/node_modules /app/node_modules
COPY --from=builder --chown=app:app /app/apps/web/node_modules ./node_modules
COPY --from=builder --chown=app:app /app/apps/web/public ./public
COPY --from=builder --chown=app:app /app/docs /app/docs
USER app
EXPOSE 3000
CMD ["sh", "-c", "node ./node_modules/next/dist/bin/next start --hostname 0.0.0.0 -p ${PORT:-3000}"]
