FROM node:24-alpine
WORKDIR /app
COPY package*.json ./
RUN npm ci --omit=dev
COPY index.mjs ./
USER node
ENV PORT=8080
EXPOSE 8080
CMD ["node","index.mjs"]
