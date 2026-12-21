// The app templates of Docker › Templates: each is a stack, its Compose
// file with {{FIELD}} where a field's value goes. Fields are `port` (a
// host port), `path` (a host folder, often a share under /mnt/user), `text`
// and `secret` (a password made up here unless one is given). Relative
// paths (./config) land in the stack's folder in appdata.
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
    ports:
      - "{{PORT}}:8384"
      - "22000:22000/tcp"
      - "22000:22000/udp"
      - "21027:21027/udp"
    volumes:
      - ./config:/var/syncthing/config
      - "{{SYNC}}:/var/syncthing/data"
    restart: unless-stopped
`,
  },
  {
    id: 'qbittorrent',
    title: 'qBittorrent',
    category: 'Downloads',
    description: 'A BitTorrent client with a web interface.',
    fields: [
      { key: 'PORT', label: 'Web port', type: 'port', value: '8082' },
      { key: 'DOWNLOADS', label: 'Downloads folder', type: 'path', value: '/mnt/user/downloads' },
    ],
    compose: `services:
  qbittorrent:
    image: lscr.io/linuxserver/qbittorrent:latest
    environment:
      WEBUI_PORT: "{{PORT}}"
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
    description: 'Blocks ads and trackers for the whole network, as its DNS server. Port 53 must be free.',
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
    description: 'Reach your apps by name, with HTTPS certificates from Let’s Encrypt. Uses ports 80 and 443.',
    fields: [{ key: 'PORT', label: 'Admin port', type: 'port', value: '81' }],
    compose: `services:
  app:
    image: jc21/nginx-proxy-manager:latest
    ports:
      - "80:80"
      - "443:443"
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
];
