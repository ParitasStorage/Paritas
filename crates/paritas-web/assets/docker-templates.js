// The app templates of Docker › Templates: each is a stack, its Compose
// file with {{FIELD}} where a field's value goes. Fields are `port` (a
// host port), `path` (a host folder, often a share under /mnt/user), `text`
// and `secret` (a password made up here unless one is given), any of them
// `optional`, and `choice`: one of `options`, each with the text that goes in
// its place, and `needs` for what the server has to have (`graphics` for
// /dev/dri, `rocm` for /dev/kfd as well). A line left empty by one is left
// out. Relative paths (./config) land in the stack's folder in appdata.
//
// Many programs run as a user of their own, and cannot write to a folder
// that Docker makes for root: the label `paritas.owner` of a service says whose its
// relative folders are, when they are made.
//
// What works with files in a share runs with the group `users` (100), whose
// folders they are, and a umask that lets the share's users change what it
// makes.
'use strict';

window.paritasTemplates = [
  {
    id: 'jellyfin',
    title: 'Jellyfin',
    category: 'Media',
    description: 'Stream your films, series and music to any device: a free media server.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8096' },
      { key: 'MEDIA', label: 'Media folder', type: 'path', value: '/mnt/user/media' },
      { key: 'GPU', label: 'Graphics for video', type: 'choice', options: [
        { label: 'Not used', text: '' },
        { label: 'Intel or AMD graphics of this server', needs: 'graphics', text: `    devices:
      - /dev/dri:/dev/dri` },
      ] },
    ],
    compose: `services:
  jellyfin:
    image: jellyfin/jellyfin:latest
    ports:
      - "{{PORT}}:8096"
    volumes:
      - ./config:/config
      - ./cache:/cache
      - "{{MEDIA}}:/media:ro"
{{GPU}}
    restart: unless-stopped
`,
  },
  {
    id: 'navidrome',
    title: 'Navidrome',
    category: 'Media',
    description: 'Your music collection, streamed to the browser and Subsonic apps.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '4533' },
      { key: 'MUSIC', label: 'Music folder', type: 'path', value: '/mnt/user/media/music' },
    ],
    compose: `services:
  navidrome:
    image: deluan/navidrome:latest
    ports:
      - "{{PORT}}:4533"
    volumes:
      - ./data:/data
      - "{{MUSIC}}:/music:ro"
    restart: unless-stopped
`,
  },
  {
    id: 'audiobookshelf',
    title: 'Audiobookshelf',
    category: 'Media',
    description: 'Audiobooks and podcasts, with progress kept across devices.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '13378' },
      { key: 'BOOKS', label: 'Audiobooks folder', type: 'path', value: '/mnt/user/media/audiobooks' },
      { key: 'PODCASTS', label: 'Podcasts folder', type: 'path', value: '/mnt/user/media/podcasts' },
    ],
    compose: `services:
  audiobookshelf:
    image: ghcr.io/advplyr/audiobookshelf:latest
    ports:
      - "{{PORT}}:80"
    volumes:
      - "{{BOOKS}}:/audiobooks"
      - "{{PODCASTS}}:/podcasts"
      - ./config:/config
      - ./metadata:/metadata
    restart: unless-stopped
`,
  },
  {
    id: 'nextcloud',
    title: 'Nextcloud',
    category: 'Productivity',
    description: 'Files, calendars and contacts in your own cloud, with a MariaDB database.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8080' },
      { key: 'DB_PASSWORD', label: 'Database password', type: 'secret' },
    ],
    compose: `services:
  app:
    image: nextcloud:stable
    ports:
      - "{{PORT}}:80"
    environment:
      MYSQL_HOST: db
      MYSQL_DATABASE: nextcloud
      MYSQL_USER: nextcloud
      MYSQL_PASSWORD: "{{DB_PASSWORD}}"
    volumes:
      - ./html:/var/www/html
    depends_on:
      - db
    restart: unless-stopped
  db:
    image: mariadb:11
    environment:
      MARIADB_DATABASE: nextcloud
      MARIADB_USER: nextcloud
      MARIADB_PASSWORD: "{{DB_PASSWORD}}"
      MARIADB_RANDOM_ROOT_PASSWORD: "yes"
    volumes:
      - ./db:/var/lib/mysql
    restart: unless-stopped
`,
  },
  {
    id: 'paperless',
    title: 'Paperless-ngx',
    category: 'Productivity',
    description: 'Scan, index and search your paper documents.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8000' },
      { key: 'CONSUME', label: 'Folder to take documents from', type: 'path', value: '/mnt/user/scans' },
      { key: 'SECRET', label: 'Secret key', type: 'secret' },
    ],
    compose: `services:
  broker:
    image: redis:7
    volumes:
      - ./redis:/data
    restart: unless-stopped
  webserver:
    image: ghcr.io/paperless-ngx/paperless-ngx:latest
    depends_on:
      - broker
    ports:
      - "{{PORT}}:8000"
    environment:
      PAPERLESS_REDIS: redis://broker:6379
      PAPERLESS_SECRET_KEY: "{{SECRET}}"
      USERMAP_GID: "100"
    volumes:
      - ./data:/usr/src/paperless/data
      - ./media:/usr/src/paperless/media
      - "{{CONSUME}}:/usr/src/paperless/consume"
    restart: unless-stopped
`,
  },
  {
    id: 'vaultwarden',
    title: 'Vaultwarden',
    category: 'Security',
    description: 'A password manager server the Bitwarden apps work with. Browsers need HTTPS to use it.',
    fields: [{ key: 'PORT', label: 'Web port', type: 'port', value: '8081' }],
    compose: `services:
  vaultwarden:
    image: vaultwarden/server:latest
    ports:
      - "{{PORT}}:80"
    volumes:
      - ./data:/data
    restart: unless-stopped
`,
  },
  {
    id: 'syncthing',
    title: 'Syncthing',
    category: 'Files',
    description: 'Keep folders in step between your computers and this server.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8384' },
      { key: 'SYNC', label: 'Folder to sync', type: 'path', value: '/mnt/user/sync' },
    ],
    compose: `services:
  syncthing:
    image: syncthing/syncthing:latest
    environment:
      PGID: "100"
      UMASK: "002"
    ports:
      - "{{PORT}}:8384"
      - "22000:22000/tcp"
      - "22000:22000/udp"
      - "21027:21027/udp"
    volumes:
      - ./home:/var/syncthing
      - "{{SYNC}}:/var/syncthing/data"
    restart: unless-stopped
`,
  },
  {
    id: 'qbittorrent',
    title: 'qBittorrent',
    category: 'Downloads',
    description: 'A BitTorrent client with a web interface. Log in as admin, with the password it makes up and writes in its logs, until you set one of your own.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8082' },
      { key: 'DOWNLOADS', label: 'Downloads folder', type: 'path', value: '/mnt/user/downloads' },
    ],
    compose: `services:
  qbittorrent:
    image: lscr.io/linuxserver/qbittorrent:latest
    environment:
      WEBUI_PORT: "{{PORT}}"
      PGID: "100"
      UMASK: "002"
      TZ: Etc/UTC
    ports:
      - "{{PORT}}:{{PORT}}"
      - "6881:6881"
      - "6881:6881/udp"
    volumes:
      - ./config:/config
      - "{{DOWNLOADS}}:/downloads"
    restart: unless-stopped
`,
  },
  {
    id: 'homeassistant',
    title: 'Home Assistant',
    category: 'Home',
    description: 'Home automation: lights, sensors and more, on the host’s network (port 8123).',
    fields: [],
    compose: `services:
  homeassistant:
    image: ghcr.io/home-assistant/home-assistant:stable
    network_mode: host
    volumes:
      - ./config:/config
    restart: unless-stopped
`,
  },
  {
    id: 'adguard',
    title: 'AdGuard Home',
    category: 'Network',
    description: 'Blocks ads and trackers for the whole network, as its DNS server. Its first page asks for the port of its web page: give 3000 there, not 80.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '3000' },
    ],
    compose: `services:
  adguardhome:
    image: adguard/adguardhome:latest
    ports:
      - "53:53/tcp"
      - "53:53/udp"
      - "{{PORT}}:3000"
    volumes:
      - ./work:/opt/adguardhome/work
      - ./conf:/opt/adguardhome/conf
    restart: unless-stopped
`,
  },
  {
    id: 'proxy',
    title: 'Nginx Proxy Manager',
    category: 'Network',
    description: 'Reach your apps by name, with HTTPS certificates from Let’s Encrypt. Ports 80 and 443 are Paritas’s own here: have your router send its ports 80 and 443 to the two below.',
    fields: [
      { key: 'PORT', label: 'Admin port', type: 'port', value: '81' },
      { key: 'HTTP', label: 'HTTP port', type: 'port', value: '8880' },
      { key: 'HTTPS', label: 'HTTPS port', type: 'port', value: '4443' },
    ],
    compose: `services:
  app:
    image: jc21/nginx-proxy-manager:latest
    ports:
      - "{{HTTP}}:80"
      - "{{HTTPS}}:443"
      - "{{PORT}}:81"
    volumes:
      - ./data:/data
      - ./letsencrypt:/etc/letsencrypt
    restart: unless-stopped
`,
  },
  {
    id: 'uptime-kuma',
    title: 'Uptime Kuma',
    category: 'Monitoring',
    description: 'Watches your sites and services, and tells you when one goes down.',
    fields: [{ key: 'PORT', label: 'Web port', type: 'port', value: '3001' }],
    compose: `services:
  uptime-kuma:
    image: louislam/uptime-kuma:1
    ports:
      - "{{PORT}}:3001"
    volumes:
      - ./data:/app/data
    restart: unless-stopped
`,
  },
  {
    id: 'grafana',
    title: 'Grafana',
    category: 'Monitoring',
    description: 'Dashboards and graphs of your metrics.',
    fields: [{ key: 'PORT', label: 'Web port', type: 'port', value: '3002' }],
    compose: `services:
  grafana:
    image: grafana/grafana-oss:latest
    user: "0"
    ports:
      - "{{PORT}}:3000"
    volumes:
      - ./data:/var/lib/grafana
    restart: unless-stopped
`,
  },
  {
    id: 'homepage',
    title: 'Homepage',
    category: 'Dashboards',
    description: 'A start page linking all your apps, with their status.',
    fields: [{ key: 'PORT', label: 'Web port', type: 'port', value: '3003' }],
    compose: `services:
  homepage:
    image: ghcr.io/gethomepage/homepage:latest
    ports:
      - "{{PORT}}:3000"
    environment:
      HOMEPAGE_ALLOWED_HOSTS: "*"
    volumes:
      - ./config:/app/config
    restart: unless-stopped
`,
  },
  {
    id: 'gitea',
    title: 'Gitea',
    category: 'Development',
    description: 'Git hosting of your own, with issues and pull requests.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '3004' },
      { key: 'SSH_PORT', label: 'SSH port', type: 'port', value: '2222' },
    ],
    compose: `services:
  gitea:
    image: gitea/gitea:latest
    ports:
      - "{{PORT}}:3000"
      - "{{SSH_PORT}}:22"
    volumes:
      - ./data:/data
    restart: unless-stopped
`,
  },
  {
    id: 'code-server',
    title: 'code-server',
    category: 'Development',
    description: 'VS Code in the browser.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8443' },
      { key: 'PASSWORD', label: 'Password', type: 'secret' },
      { key: 'PROJECTS', label: 'Projects folder', type: 'path', value: '/mnt/user/projects' },
    ],
    compose: `services:
  code-server:
    image: lscr.io/linuxserver/code-server:latest
    environment:
      PASSWORD: "{{PASSWORD}}"
      PGID: "100"
      UMASK: "002"
      TZ: Etc/UTC
    ports:
      - "{{PORT}}:8443"
    volumes:
      - ./config:/config
      - "{{PROJECTS}}:/projects"
    restart: unless-stopped
`,
  },
  {
    id: 'mariadb',
    title: 'MariaDB',
    category: 'Databases',
    description: 'The MySQL-compatible database server.',
    fields: [
      { key: 'PORT', label: 'Port', type: 'port', value: '3306' },
      { key: 'ROOT_PASSWORD', label: 'Root password', type: 'secret' },
    ],
    compose: `services:
  mariadb:
    image: mariadb:11
    environment:
      MARIADB_ROOT_PASSWORD: "{{ROOT_PASSWORD}}"
    ports:
      - "{{PORT}}:3306"
    volumes:
      - ./data:/var/lib/mysql
    restart: unless-stopped
`,
  },
  {
    id: 'postgres',
    title: 'PostgreSQL',
    category: 'Databases',
    description: 'The PostgreSQL database server.',
    fields: [
      { key: 'PORT', label: 'Port', type: 'port', value: '5432' },
      { key: 'PASSWORD', label: 'Password of postgres', type: 'secret' },
    ],
    compose: `services:
  postgres:
    image: postgres:17
    environment:
      POSTGRES_PASSWORD: "{{PASSWORD}}"
    ports:
      - "{{PORT}}:5432"
    volumes:
      - ./data:/var/lib/postgresql/data
    restart: unless-stopped
`,
  },
  {
    id: 'redis',
    title: 'Redis',
    category: 'Databases',
    description: 'An in-memory key-value store.',
    fields: [{ key: 'PORT', label: 'Port', type: 'port', value: '6379' }],
    compose: `services:
  redis:
    image: redis:7
    ports:
      - "{{PORT}}:6379"
    volumes:
      - ./data:/data
    restart: unless-stopped
`,
  },
  {
    id: 'plex',
    title: 'Plex',
    category: 'Media',
    description: 'Films, series and music, on televisions and phones too. Its page is on port 32400, at /web. A claim code from plex.tv/claim joins it to your account; it is good for four minutes.',
    fields: [
      { key: 'MEDIA', label: 'Media folder', type: 'path', value: '/mnt/user/media' },
      { key: 'CLAIM', label: 'Claim code', type: 'text', value: '', optional: true },
      { key: 'GPU', label: 'Graphics for video', type: 'choice', options: [
        { label: 'Not used', text: '' },
        { label: 'Intel or AMD graphics of this server', needs: 'graphics', text: `    devices:
      - /dev/dri:/dev/dri` },
      ] },
    ],
    compose: `services:
  plex:
    image: lscr.io/linuxserver/plex:latest
    network_mode: host
    environment:
      PGID: "100"
      UMASK: "002"
      TZ: Etc/UTC
      VERSION: docker
      PLEX_CLAIM: "{{CLAIM}}"
    volumes:
      - ./config:/config
      - "{{MEDIA}}:/media"
{{GPU}}
    restart: unless-stopped
`,
  },
  {
    id: 'immich',
    title: 'Immich',
    category: 'Media',
    description: 'Photos and videos from your phones, with albums, faces and search, as in Google Photos. Needs 6 GB of memory or more. Keep a copy of the photos elsewhere too.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '2283' },
      { key: 'PHOTOS', label: 'Photos folder', type: 'path', value: '/mnt/user/photos' },
      { key: 'DB_PASSWORD', label: 'Database password', type: 'secret' },
      { key: 'GPU', label: 'Graphics for video', type: 'choice', options: [
        { label: 'Not used', text: '' },
        { label: 'Intel or AMD graphics of this server', needs: 'graphics', text: `    devices:
      - /dev/dri:/dev/dri` },
      ] },
    ],
    compose: `services:
  server:
    image: ghcr.io/immich-app/immich-server:release
    depends_on:
      - redis
      - database
    ports:
      - "{{PORT}}:2283"
    environment:
      DB_HOSTNAME: database
      DB_USERNAME: postgres
      DB_DATABASE_NAME: immich
      DB_PASSWORD: "{{DB_PASSWORD}}"
      REDIS_HOSTNAME: redis
    volumes:
      - "{{PHOTOS}}:/data"
      - ./cache:/cache
      - /etc/localtime:/etc/localtime:ro
{{GPU}}
    restart: unless-stopped
  immich-machine-learning:
    image: ghcr.io/immich-app/immich-machine-learning:release
    volumes:
      - ./models:/cache
    restart: unless-stopped
  redis:
    image: valkey/valkey:9
    restart: unless-stopped
  database:
    image: ghcr.io/immich-app/postgres:19-vectorchord1.5.0
    environment:
      POSTGRES_USER: postgres
      POSTGRES_DB: immich
      POSTGRES_PASSWORD: "{{DB_PASSWORD}}"
      POSTGRES_INITDB_ARGS: --data-checksums
    volumes:
      - ./database:/var/lib/postgresql/data
    shm_size: 128mb
    restart: unless-stopped
`,
  },
  {
    id: 'pihole',
    title: 'Pi-hole',
    category: 'Network',
    description: 'Blocks ads and trackers for the whole network, as its DNS server. Its page is at /admin. Give this server’s address as the DNS server in your router.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8053' },
      { key: 'PASSWORD', label: 'Password', type: 'secret' },
    ],
    compose: `services:
  pihole:
    image: pihole/pihole:latest
    ports:
      - "53:53/tcp"
      - "53:53/udp"
      - "{{PORT}}:80"
    environment:
      TZ: Etc/UTC
      FTLCONF_webserver_api_password: "{{PASSWORD}}"
      FTLCONF_dns_listeningMode: ALL
    volumes:
      - ./etc-pihole:/etc/pihole
    cap_add:
      - SYS_NICE
    restart: unless-stopped
`,
  },
  {
    id: 'wikijs',
    title: 'Wiki.js',
    category: 'Productivity',
    description: 'A wiki with a modern editor. Its first page asks for the administrator’s email address and password.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '3005' },
      { key: 'DB_PASSWORD', label: 'Database password', type: 'secret' },
    ],
    compose: `services:
  wiki:
    image: ghcr.io/requarks/wiki:2
    depends_on:
      - db
    init: true
    ports:
      - "{{PORT}}:3000"
    environment:
      DB_TYPE: postgres
      DB_HOST: db
      DB_PORT: 5432
      DB_USER: wikijs
      DB_PASS: "{{DB_PASSWORD}}"
      DB_NAME: wiki
    restart: unless-stopped
  db:
    image: postgres:17-alpine
    environment:
      POSTGRES_DB: wiki
      POSTGRES_USER: wikijs
      POSTGRES_PASSWORD: "{{DB_PASSWORD}}"
    volumes:
      - ./database:/var/lib/postgresql/data
    restart: unless-stopped
`,
  },
  {
    id: 'mediawiki',
    title: 'MediaWiki',
    category: 'Productivity',
    description: 'The wiki that Wikipedia runs on. In its first steps, the database is of the kind MariaDB, its host db, its name and user wiki, with the password below. They end with a file, LocalSettings.php: put it in this stack’s folder in appdata, take the # off its line under Edit…, and save.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8084' },
      { key: 'DB_PASSWORD', label: 'Database password', type: 'secret' },
    ],
    compose: `services:
  mediawiki:
    image: mediawiki:latest
    depends_on:
      - db
    labels:
      paritas.owner: "33:33"
    ports:
      - "{{PORT}}:80"
    volumes:
      - ./images:/var/www/html/images
      # - ./LocalSettings.php:/var/www/html/LocalSettings.php
    restart: unless-stopped
  db:
    image: mariadb:11
    environment:
      MARIADB_RANDOM_ROOT_PASSWORD: "yes"
      MARIADB_DATABASE: wiki
      MARIADB_USER: wiki
      MARIADB_PASSWORD: "{{DB_PASSWORD}}"
    volumes:
      - ./database:/var/lib/mysql
    restart: unless-stopped
`,
  },
  {
    id: 'homer',
    title: 'Homer',
    category: 'Dashboards',
    description: 'A plain start page with links to your apps. They are written in assets/config.yml, in this stack’s folder in appdata.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8085' },
    ],
    compose: `services:
  homer:
    image: b4bz/homer:latest
    labels:
      paritas.owner: "1000:1000"
    ports:
      - "{{PORT}}:8080"
    volumes:
      - ./assets:/www/assets
    restart: unless-stopped
`,
  },
  {
    id: 'n8n',
    title: 'n8n',
    category: 'Automation',
    description: 'Joins apps and services into workflows. Its first page asks you to make the owner’s account.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '5678' },
    ],
    compose: `services:
  n8n:
    image: docker.n8n.io/n8nio/n8n:latest
    labels:
      paritas.owner: "1000:1000"
    ports:
      - "{{PORT}}:5678"
    environment:
      GENERIC_TIMEZONE: Etc/UTC
      TZ: Etc/UTC
      # Its page is reached without HTTPS here. Behind a proxy with HTTPS,
      # take this out.
      N8N_SECURE_COOKIE: "false"
      # Its workflows and keys go in .n8n there.
      N8N_USER_FOLDER: /data
    volumes:
      - ./data:/data
    restart: unless-stopped
`,
  },
  {
    id: 'nodered',
    title: 'Node-RED',
    category: 'Home',
    description: 'Automations drawn as flows, often beside Home Assistant. It has no login at first: set one in data/settings.js.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '1880' },
    ],
    compose: `services:
  nodered:
    image: nodered/node-red:latest
    labels:
      paritas.owner: "1000:1000"
    ports:
      - "{{PORT}}:1880"
    environment:
      TZ: Etc/UTC
    volumes:
      - ./data:/data
    restart: unless-stopped
`,
  },
  {
    id: 'ollama',
    title: 'Ollama with Open WebUI',
    category: 'AI',
    description: 'Language models on your own server, with a page to chat with them. Models take 2 to 40 GB each, and as much memory. An NVIDIA card cannot be used here: Paritas has no NVIDIA driver for containers. Give such a card to a virtual machine instead.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '3006' },
      { key: 'GPU', label: 'Graphics card', type: 'choice', options: [
        { label: 'None: the processor alone, slowly', text: '    image: ollama/ollama:latest' },
        { label: 'Intel or AMD, by Vulkan', needs: 'graphics', text: `    image: ollama/ollama:latest
    devices:
      - /dev/dri:/dev/dri` },
        { label: 'AMD, by ROCm (newer Radeon cards)', needs: 'rocm', text: `    image: ollama/ollama:rocm
    devices:
      - /dev/kfd:/dev/kfd
      - /dev/dri:/dev/dri` },
      ] },
      { key: 'SECRET', label: 'Secret key', type: 'secret' },
    ],
    compose: `services:
  ollama:
{{GPU}}
    volumes:
      - ./ollama:/root/.ollama
    restart: unless-stopped
  webui:
    image: ghcr.io/open-webui/open-webui:main
    depends_on:
      - ollama
    ports:
      - "{{PORT}}:8080"
    environment:
      OLLAMA_BASE_URL: http://ollama:11434
      WEBUI_SECRET_KEY: "{{SECRET}}"
    volumes:
      - ./webui:/app/backend/data
    restart: unless-stopped
`,
  },
  {
    id: 'actual',
    title: 'Actual Budget',
    category: 'Productivity',
    description: 'Keeps a household’s budget. Browsers open it by HTTPS only: reach it through Nginx Proxy Manager, with a certificate.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '5006' },
    ],
    compose: `services:
  actual:
    image: actualbudget/actual-server:latest
    ports:
      - "{{PORT}}:5006"
    volumes:
      - ./data:/data
    restart: unless-stopped
`,
  },
  {
    id: 'memos',
    title: 'Memos',
    category: 'Productivity',
    description: 'Quick notes, as easily as a message. Its first page asks you to make the administrator’s account.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '5230' },
    ],
    compose: `services:
  memos:
    image: neosmemo/memos:stable
    ports:
      - "{{PORT}}:5230"
    volumes:
      - ./data:/var/opt/memos
    restart: unless-stopped
`,
  },
  {
    id: 'esphome',
    title: 'ESPHome',
    category: 'Home',
    description: 'Makes sensors and switches of ESP32 and ESP8266 boards, for Home Assistant. It is on the host’s network (port 6052), to find them; log in as admin.',
    fields: [
      { key: 'PASSWORD', label: 'Password of admin', type: 'secret' },
      { key: 'USB', label: 'Board on this server', type: 'choice', options: [
        { label: 'None: over the network', text: '' },
        { label: 'By a USB adapter (/dev/ttyUSB0), plugged in now', text: `    devices:
      - /dev/ttyUSB0:/dev/ttyUSB0` },
      ] },
    ],
    compose: `services:
  esphome:
    image: ghcr.io/esphome/esphome:stable
    network_mode: host
    environment:
      ESPHOME_USERNAME: admin
      ESPHOME_PASSWORD: "{{PASSWORD}}"
      TZ: Etc/UTC
{{USB}}
    volumes:
      - ./config:/config
    restart: unless-stopped
`,
  },
  {
    id: 'tasmoadmin',
    title: 'TasmoAdmin',
    category: 'Home',
    description: 'Looks after devices with Tasmota: finds, names, controls and updates them.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '5555' },
    ],
    compose: `services:
  tasmoadmin:
    image: ghcr.io/tasmoadmin/tasmoadmin:latest
    ports:
      - "{{PORT}}:80"
    environment:
      TZ: Etc/UTC
    volumes:
      - ./data:/data
    restart: unless-stopped
`,
  },
];
