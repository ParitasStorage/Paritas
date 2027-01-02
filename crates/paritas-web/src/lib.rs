//! The Paritas web interface: a small HTTP server showing a running array's
//! state, as the control socket of `paritas serve` reports it, and, once
//! logged in, replacing a missing disk and stopping the array.
//!
//! It runs as its own process (`paritas web`), so a fault in it cannot take
//! the array down.
//!
//! # Security
//!
//! - It listens on localhost by default. There, every request must name
//!   localhost as its `Host`, so that a web page elsewhere cannot reach it
//!   by pointing its own host name at 127.0.0.1 (DNS rebinding).
//! - Logging in is possible over HTTPS ([`tls`]), or on localhost (reached
//!   directly or through an SSH tunnel), so the password never crosses the
//!   network in clear. Over plain HTTP elsewhere, nobody can log in.
//!   Over HTTPS the session cookie is `Secure`.
//! - Nothing about the system is served without a login: only the page
//!   itself and `/api/session` (whether one can log in).
//! - Sessions live in a cookie that scripts cannot read (`HttpOnly`) and
//!   other sites cannot send (`SameSite=Strict`). Every request that changes
//!   something must also carry the session's CSRF token in the
//!   `X-Paritas-CSRF` header, be JSON, and come from this page's origin.
//! - Disks are never forced from the web: only blank disks, or a member's
//!   own disk, can replace it.
//!
//! # Routes
//!
//! | Route | Answer |
//! | --- | --- |
//! | `GET /`, `/app.js`, `/style.css`, `/icon.svg` | The page and its assets, built into the binary. |
//! | `GET /api/status` | `{"running":true,"status":{…}}` (an [`ArrayStatus`]), or `{"running":false,"stopped":{…}}` (a [`StoppedStatus`](paritasd::control::StoppedStatus), `null` if no server runs). Logged in. |
//! | `GET /api/session` | `{"logged_in":…,"csrf":…,"password_set":…,"login_allowed":…,"tls":…,"demo":…}`: the only answer without a login besides the page itself, saying nothing about the system. |
//! | `POST /api/login` | `{"password":"…"}`: logs in, setting the session cookie. |
//! | `POST /api/setup` | `{"code":"…","password":"…"}`: sets the first password while none is set, given the setup code from the server's screen, and logs in (409 once one is set). HTTPS or localhost only. |
//! | `POST /api/logout` | Ends the session. |
//! | `POST /api/logout/all` | Ends every login, this one too. Logged in. |
//! | `GET /api/certificate` | `{"https":true,"certificate":{"own":…,"names":[…],"issuer":…,"self_signed":…,"from":…,"until":…,"fingerprint":…,"problem":…}}`: what the page is served with; `null` where it cannot be changed here. Logged in. |
//! | `POST /api/certificate` | `{"pem":"…"}`: the administrator's own certificate, those leading to its authority, and its key; served at once. Never given back. Logged in. |
//! | `POST /api/certificate/remove` | Serves the one Paritas made again. Logged in. |
//! | `GET /api/acme` | `{"acme":{…}}` ([`AcmeInfo`](paritasd::acme::AcmeInfo)): the certificate gotten from Let's Encrypt, without the values of the access to the DNS provider. Logged in. |
//! | `POST /api/acme`, `/api/acme/forget` | An [`AcmeSettings`](paritasd::acme::AcmeSettings): gets one in the background, and renews it from then on; nothing: renews it no more. Logged in. |
//! | `POST /api/password` | `{"current":"…","new":"…"}`: changes the web password; every other login ends. Logged in. |
//! | `GET /api/disks` | The disks not in the array ([`DiskInfo`]). Logged in. |
//! | `POST /api/replace` | `{"member":"disk3","disk":"/dev/sdg"}`. Logged in. |
//! | `POST /api/add` | `{"disk":"/dev/sdg","erase":false,"parity":false}`: adds a data disk (or, with `parity`, a parity disk) to the stopped array, then starts it. A data disk larger than the smallest parity disk is used as far as that. Logged in. |
//! | `POST /api/check` | `{"action":"start","policy":"report"}`: starts a parity check while the array is served (`policy`: `report`, `rewrite` or `repair`); `{"action":"pause"}`, `resume`, `cancel`; `{"action":"schedule","every_days":30,"hours":"01:00-06:00"}` (0: never; `hours`, which scheduled checks keep to, or `any`, may be left out, as may `every_days` with it). `resume` also has one that waits for its hours go on now. Logged in. |
//! | `POST /api/trust` | `{"members":["disk 2"]}`: accepts out-of-date data disks as they are, rebuilding parity, and starts the stopped array. Logged in. |
//! | `POST /api/create` | `{"parity":["/dev/sdb"],"data":["/dev/sdc"],"erase":false}`: creates the array and starts it, while none exists; with no parity disk only if `"unprotected":true` is added. Logged in. |
//! | `POST /api/stop` | Stops the array (the server keeps running). Logged in. |
//! | `POST /api/start` | `{"force":false}`: starts the stopped array; `force` starts it with members not found. Logged in. |
//! | `POST /api/detach` | `{"disk":"/dev/sde"}`: spins a disk not in the array down and detaches it, for hot-swapping. Logged in. |
//! | `POST /api/rescan` | Looks for disks put in since. Logged in. |
//! | `GET /api/shares` | `{"running":true,"shares":[…]}` ([`ShareStatus`]). Logged in. |
//! | `POST /api/share` | A [`ShareConfig`]: creates a share or changes its settings. Logged in. |
//! | `POST /api/share/remove` | `{"name":"media"}`: removes an empty share; with `"delete_files":true`, one with files, deleting them. Logged in. |
//! | `GET /api/users` | `{"users":["alice",…],"user_shares":"home","web":[{"name":"alice","role":"viewer","two_step":false}]}`: who may use the shares, the share holding each one's own folder (`null`: none), and who has a login here. Logged in. |
//! | `POST /api/user/add`, `/api/user/password` | `{"name":"alice","password":"…"}`. Logged in. |
//! | `POST /api/user/remove` | `{"name":"alice"}`. Logged in. |
//! | `POST /api/user/web` | `{"name":"alice","role":"viewer","password":"…"}` lets a user log in here too, as `administrator`, `viewer` or `user` (see [`paritasd::web_users`]); without a password, they keep theirs. The role `off` takes the login away. Logged in. |
//! | `POST /api/user/shares` | `{"share":"home"}` gives each user a share of their own, a folder in that share; `{"share":null}` none. Logged in. |
//! | `GET /api/system` | `{"system":{…}}` ([`SystemInfo`](paritasd::system::SystemInfo)): host name, time zone, network, SSH keys, interfaces, time zones. Logged in. |
//! | `GET /api/hardware` | `{"hardware":{…}}` ([`Hardware`](paritasd::hardware::Hardware)): the system (processor, memory, board, firmware, sensors) and its PCI and USB devices with their drivers. Logged in. |
//! | `GET /api/open-files` | `{"open":{"files":[…],"left_out":0}}` ([`OpenFiles`](paritasd::open_files::OpenFiles)): the files in use, by whom and by what. Logged in. |
//! | `GET /api/undelete?filter=…` | `{"undelete":{"info":{…},"matching":3,"files":[…]}}` ([`UndeletePage`](paritasd::undelete::UndeletePage)): the deleted files that were found, and how far it is. Logged in. |
//! | `POST /api/undelete` | `{"act":{"what":"find","disk":"disk1","thorough":false}}`, `restore` with `share`, `inodes` or `filter`, and `damaged`, `stop` or `forget` ([`Act`](paritasd::undelete::Act)). Logged in. |
//! | `GET /api/drives` | `{"drives":{"parts":[…],"drives":[…]}}` ([`Topology`](paritasd::topology::Topology)): what each disk is attached to: controllers, SAS expanders, USB hubs. Logged in. |
//! | `GET /api/hardware/kernel-log` | `{"log":{"boot_time":…,"messages":[…]}}` ([`KernelLog`](paritasd::hardware::KernelLog)): the kernel's messages since the system started. Logged in. |
//! | `GET /api/diagnostics` | The diagnostics report, as a text file to download: versions, hardware, the array, settings and recent logs, with personal and sensitive details taken out ([`paritasd::diagnostics`]). Logged in. |
//! | `POST /api/system` | A [`SystemSettings`](paritasd::system::SystemSettings), all of it: applies and keeps it (Paritas OS only). Logged in. |
//! | `POST /api/system/network/confirm` | `{}`: keeps the network change waiting (`pending_network` in `GET /api/system`), which is undone otherwise once its time is up. Logged in. |
//! | `POST /api/system/network/revert` | `{}`: undoes the network change waiting, now. Logged in. |
//! | `POST /api/system/root-password` | `{"password":"…"}`: root's console password. Logged in. |
//! | `POST /api/system/clock` | `{"time":1765500000}` (seconds since 1970): sets the clock, when NTP does not keep it (Paritas OS only). Logged in. |
//! | `GET /api/notifications` | `{"notifications":[…],"unread":2}` ([`NotificationList`](paritasd::notify::NotificationList)), newest first. Logged in. |
//! | `POST /api/notifications/read` | `{"ids":[4,5]}`, or `{}` for all: marks notifications read. Logged in. |
//! | `POST /api/notifications/clear` | Empties the history. Logged in. |
//! | `GET /api/notify` | `{"notify":{…}}` ([`NotifyInfo`](paritasd::notify::NotifyInfo)): where notifications go, secrets shown as `********`, and how the last sending to each went. Logged in. |
//! | `POST /api/notify` | A [`Settings`](paritasd::notify::Settings), all of it; secrets sent as `********` are kept. Logged in. |
//! | `POST /api/cache` | `{"disk":"/dev/nvme0n1","filesystem":"xfs","erase":false}`: makes the cache on an unassigned disk (partitioned and formatted). Its state is in `GET /api/status`'s `cache`. Logged in. |
//! | `POST /api/cache/mirror` | `{"disk":"/dev/nvme1n1","instead":"/dev/nvme0n1","erase":false}`: mirrors the cache on another disk (`instead`: in place of one of its two). `POST /api/cache` takes `mirror`, a second disk, too. Logged in. |
//! | `POST /api/cache/remove` | `{"force":false}`: stops using the cache; refused while shares' files are on it unless `force`. Logged in. |
//! | `POST /api/cache/settings` | `{"min_free":2147483648,"mover_at":"03:40"}` (either; `mover_at` may be `off`): the cache's settings. Logged in. |
//! | `POST /api/cache/mover` | `{"action":"start"}` (or `stop`): runs the mover now, or stops it after its file. Logged in. |
//! | `POST /api/empty` | `{"action":"plan","disk":"disk3","to":["disk1"],"order":"most-free"}` (`to` and `order` may be left out), then `{"action":"start"}` or `{"action":"stop"}`: moves all the files off a data disk. How it stands is in `GET /api/status`'s `emptying`. Logged in. |
//! | `POST /api/take-out` | `{"disk":"disk3"}`: takes a data disk that was emptied (or holds nothing) out of the array, in the background. Logged in. |
//! | `GET /api/docker` | `{"docker":{…}}` ([`DockerInfo`](paritasd::docker::DockerInfo)): Docker, its disk, and each Compose project's containers. Logged in. |
//! | `POST /api/docker` | `{"enabled":true,"location":"auto"}` (either; `location` is `auto`, `usb` or a data disk, `disk2`): turns Docker on or off, or moves its data. Logged in. |
//! | `GET /api/docker/compose?name=<p>` | `{"name":…,"compose":"…"}`: a project's Compose file. Logged in. |
//! | `GET /api/docker/logs?name=<p>&lines=<n>` | `{"name":…,"logs":"…"}`: its containers' logs, the last `n` lines of each (200). Logged in. |
//! | `GET /api/docker/env?name=<p>` | `{"name":…,"env":"…"}`: a project's variables (its `.env`), as they were written. Logged in. |
//! | `POST /api/docker/project` | `{"name":"web","compose":"services: …","env":"PASSWORD=…","autostart":true}`: adds or changes a project, checked by Compose; without `env`, its variables stay as they are. Logged in. |
//! | `POST /api/docker/registry` | A registry of images added or changed: `{"address":"registry.example.com","user":"me","password":"…","insecure":false,"ca":"…","mirror":false}`; what is not given stays. Logged in. |
//! | `POST /api/docker/registry/remove` | `{"address":"registry.example.com"}`. Logged in. |
//! | `POST /api/docker/updates` | Asks the registries now for newer images of the containers. Logged in. |
//! | `POST /api/docker/project/remove` | `{"name":"web"}`: takes it down and removes it (volumes and folder kept). Logged in. |
//! | `POST /api/docker/project/action` | `{"name":"web","action":"up"}` (`down`, `restart`, `pull`, `update`): in the background. Logged in. |
//! | `GET /api/docker/objects` | `{"objects":{"containers":[…],"networks":[…],"volumes":[…]}}` ([`DockerObjects`](paritasd::docker_objects::DockerObjects)): every container, network and volume. Logged in. |
//! | `GET /api/docker/container?name=<c>` | `{"container":{…}}` ([`ContainerDetail`](paritasd::docker_objects::ContainerDetail)): a container in detail. Logged in. |
//! | `GET /api/docker/container/logs?name=<c>&lines=<n>` | `{"name":…,"logs":"…"}`: its log, the last `n` lines (200). Logged in. |
//! | `POST /api/docker/container/action` | `{"name":"web","action":"stop"}` (`start`, `restart`, `kill`, `pause`, `unpause`, `remove`). Logged in. |
//! | `POST /api/docker/network` | `{"name":"lan","driver":"macvlan","parent":"eth0","subnet":"192.168.1.0/24","gateway":"192.168.1.1","ip_range":"192.168.1.192/27","internal":false}` (only `name` needed): makes a network. Logged in. |
//! | `POST /api/docker/network/remove` | `{"name":"lan"}`: removes a network no container is on. Logged in. |
//! | `POST /api/docker/volume` | `{"name":"data"}`: makes a volume. Logged in. |
//! | `POST /api/docker/volume/remove` | `{"name":"data"}`: removes a volume no container uses, with its files. Logged in. |
//! | `GET /api/docker/images` | `{"images":{"images":[…],"bytes":…,"unused_bytes":…}}` ([`DockerImages`](paritasd::docker_images::DockerImages)): every image, and what they take. Logged in. |
//! | `POST /api/docker/image/remove` | `{"id":"0123456789ab"}`: removes an image no container was made from. Logged in. |
//! | `POST /api/docker/images/prune` | `{"all":false}`: removes the images updates left behind, or with `all` every one no container uses. Logged in. |
//! | `GET /api/console` | `{"consoles":["3f…"],"containers":[{"id":"4a…","name":"web-app-1","root":false}]}`: this login's open consoles, and those in containers. Logged in. |
//! | `POST /api/console/open` | `{"cols":120,"rows":40}`: opens a terminal running root's shell, or with `"container":"web-app-1"` (and `"root":true`) a shell in that container; answers `{"id":"3f…"}`. It ends with the login. Logged in. |
//! | `GET /api/console/output?id=<c>&from=<n>` | Its output as it comes, from byte `n` on (or the oldest kept; `X-Paritas-At` gives that place, and where the output so far ends), until the shell ends or another request asks. Logged in. |
//! | `POST /api/console/switch` | `{"off":true}`: no console can be opened, and those open are closed; `{"off":false,"password":"…"}`: they can again. Logged in. |
//! | `POST /api/console/input` | `{"id":"3f…","data":"ls\r"}`: types into it (`"hex":"6c73"` for bytes). Logged in. |
//! | `POST /api/console/resize` | `{"id":"3f…","cols":80,"rows":24}`. Logged in. |
//! | `POST /api/console/close` | `{"id":"3f…"}`: hangs up on its shell. Logged in. |
//! | `GET /api/packages` | `{"packages":{…}}` ([`PackagesInfo`](paritasd::packages::PackagesInfo)): the optional packages, and which are installed. Logged in. |
//! | `GET /api/mirror` | `{"sending":{…},"receiving":{…}}` ([`SendingInfo`](paritasd::mirror_backup::sending::SendingInfo), [`ReceivingInfo`](paritasd::mirror_backup::receiving::ReceivingInfo)), or `{"unavailable":"…"}`. Logged in. |
//! | `POST /api/mirror/…` | `key`, `enter`, `accept`, `forget`, `copy`, `copy/forget`, `copy/run`, `versions`, `restore`, `receiving`, `invite`, `end`: the requests of Mirror Backup (see [`Request`](paritasd::control::Request)). Logged in. |
//! | `GET /api/spinup` | `{"spinup":{…}}` ([`SpinUpInfo`](paritasd::spinup::SpinUpInfo)): how disks spin up, and what the server takes. Logged in. |
//! | `POST /api/spinup` | A [`SpinUpSettings`](paritasd::spinup::SpinUpSettings), all of it. Logged in. |
//! | `GET /api/allowlist` | `{"allowlist":{…}}` ([`AllowlistInfo`](paritasd::allowlist::AllowlistInfo)): who may reach the server. Logged in. |
//! | `POST /api/allowlist` | An [`AllowlistSettings`](paritasd::allowlist::AllowlistSettings), all of it. 409 if it would shut out who asks. Logged in. |
//! | `GET /api/arrays` | `{"arrays":[…]}` ([`ArrayInfo`](paritasd::arrays::ArrayInfo)): the arrays, started or not. Reads each disk's label. Logged in. |
//! | `POST /api/arrays/act` | `{"array":"…","action":"start"}`, `stop`, `rename`, `add` (both with `"name"`) or `forget`. Logged in. |
//! | `GET /api/pools` | `{"pools":[…]}` ([`PoolStatus`](paritasd::pools::PoolStatus)): the pools, and those on connected disks that are not known here. Logged in. |
//! | `GET /api/encryption` | `{"encryption":{…}}` ([`EncryptionInfo`](paritasd::crypt::EncryptionInfo)): whether the server has a passphrase and waits for it, and the encrypted disks. Logged in. |
//! | `POST /api/encryption` | `{"act":{"unlock":{"secret":"…"}}}`: an [`Act`](paritasd::crypt::Act). `prepare` is answered with `{"recovery_key":"…"}`. Logged in. |
//! | `POST /api/pools` | `{"pool":"Fast","act":{"act":"create","disks":["/dev/sdb","/dev/sdc"],"copies":2}}`: a [`PoolAct`](paritasd::pools::PoolAct). Logged in. |
//! | `GET /api/remotes` | `{"remotes":{…}}` ([`RemotesInfo`](paritasd::remotes::RemotesInfo)): shares of other computers mounted here. Logged in. |
//! | `POST /api/remotes` | `{"share":{…},"was":"…"}`: a [`RemoteShare`](paritasd::remotes::RemoteShare), new or in place of `was`, kept and mounted. Logged in. |
//! | `POST /api/remotes/act` | `{"name":"…","action":{"what":"connect"}}`, `disconnect` or `forget`, with `"force":true` even if in use. Logged in. |
//! | `GET /api/wifi` | `{"wifi":{…}}` ([`WifiInfo`](paritasd::wifi::WifiInfo)): the adapters, and the network it joins, without its password. Logged in. |
//! | `POST /api/wifi` | `{"act":"scan"}`, answered with `{"networks":[…]}`, or another [`WifiAct`](paritasd::wifi::WifiAct), such as `{"act":{"join":{"country":"DE","ssid":"Home","password":"…"}}}`. Logged in. |
//! | `GET /api/tailscale` | `{"tailscale":{…}}` ([`TailscaleInfo`](paritasd::tailscale::TailscaleInfo)). Logged in. |
//! | `POST /api/tailscale` | A [`TailscaleSettings`](paritasd::tailscale::TailscaleSettings), all of it. Logged in. |
//! | `POST /api/stick/upload` | A backup of the stick's settings, as `GET /api/stick/archive` gives it: restored. Logged in. |
//! | `POST /api/share/rename` | `{"name":"media","to":"films"}`: gives a share another name. Logged in. |
//! | `POST /api/disk/fscheck` | `{"member":"disk 2","repair":false,"drop_log":false}`: checks its filesystem in the background, or repairs it. Logged in. |
//! | `POST /api/share/bin/restore` | `{"share":"media","items":[".recycle/films/a.mkv"]}`: puts them back where they were deleted. Logged in. |
//! | `GET /api/share/snapshots?share=media` | `{"snapshots":{…}}` ([`ShareSnapshots`](paritasd::snapshots::ShareSnapshots)): how it was at earlier times. Logged in. |
//! | `POST /api/share/snapshots` | `{"share":"media","action":"take","label":"Before the move"}`, or `"action":"remove","time":1765500000`. Logged in. |
//! | `GET /api/share/doubles` | `{"doubles":{…}}` ([`DoublesInfo`](paritasd::control::DoublesInfo)): the files of the shares that several disks have, as last looked for. Logged in. |
//! | `POST /api/share/doubles` | `{"action":"find"}` looks for them in the background; `clean` removes the second one where both are the same. Logged in. |
//! | `POST /api/share/bin/empty` | `{"share":"media"}`: deletes all in its recycle bin for good. Logged in. |
//! | `POST /api/shares/measure` | `{"shares":["media"]}`, or none for every share: counts what they hold, in the background; `GET /api/shares` then has it. Logged in. |
//! | `POST /api/change`, `/api/change/cancel` | `{"member":"disk2","disk":"/dev/sdx","erase":false}`: changes the disk of a member in use; `{}`. Logged in. |
//! | `POST /api/disk/erase` | `{"disk":"/dev/sdx","confirm":"/dev/sdx","serial":"…"}`, or `disk2` for both: erases a disk that is not in the array and not in use, or a data disk's filesystem, with everything on it. `confirm` is its name as it was typed; `serial`, which may be left out, the serial number of the disk that was shown: another of that name is refused. Logged in. |
//! | `POST /api/stick/copy` | `{"disk":"/dev/sdx","confirm":"/dev/sdx","serial":"…"}`: has a disk that is in no use become a copy of the boot drive, in the background; everything on it is lost. How far it is, is in `GET /api/stick`'s `copy`. Logged in. |
//! | `POST /api/grow` | `{"member":"disk 2","cancel":false}`: has a data disk use the rest of its disk, as far as the smallest parity disk goes, from the next start of the array on; or ends that. Which could, and how far they are, is in `GET /api/status`'s `room` and `growing`. Logged in. |
//! | `GET /api/checksums` | `{"checksums":{…}}` ([`SumsInfo`](paritasd::sums::SumsInfo)). Logged in. |
//! | `POST /api/checksums` | `{"action":"start"}`, or `pause`, `resume`, `cancel`, `schedule` with `"every_days"`, `accept` or `mend` with `"path"`. Logged in. |
//! | `GET /api/sas` | `{"sas":{…}}` ([`SasInfo`](paritasd::sas::SasInfo)). Logged in. |
//! | `POST /api/sas/take`, `/api/sas/remove` | `{"folder":"/mnt/user/…"}`; `{"name":"2118it.bin"}`. Logged in. |
//! | `POST /api/sas/update` | `{"slot":"0000:01:00.0","firmware":"2118it.bin"}`, with `"bios"` too if wanted. Logged in. |
//! | `GET /api/ups` | `{"ups":{…}}` ([`UpsInfo`](paritasd::ups::UpsInfo)). Logged in. |
//! | `POST /api/ups` | A [`UpsSettings`](paritasd::ups::UpsSettings), all of it. Logged in. |
//! | `GET /api/history?range=<hour or day>` | `{"history":{…}}` ([`HistoryInfo`](paritasd::history::HistoryInfo)): the processor, the memory, the network and the array's disks, now and over the last hour or day. Logged in. |
//! | `GET /api/usage` | `{"usage":{"containers":{"0123456789ab":{"cpu":34,"memory":…}},"machines":{…}}}` ([`UsageInfo`](paritasd::usage::UsageInfo)): what each running container (by ID) and virtual machine (by name) takes, the processor in tenths of a percent. Logged in. |
//! | `POST /api/tailscale/login`, `/api/tailscale/logout` | `{}`, or `{"key":"tskey-…"}` to log in with a key. Logged in. |
//! | `GET /api/transfers` | `{"transfers":{…}}` ([`TransfersInfo`](paritasd::transfers::TransfersInfo)): the connections to other computers. Logged in. |
//! | `POST /api/transfers/save`, `/forget`, `/key` | A [`Connection`](paritasd::transfers::Connection); `{"name":"…"}`; `{}`: makes this server an SSH key. Logged in. |
//! | `POST /api/transfers/identify` | `{"host":"…","port":22}`: answers `{"host_keys":{…}}` ([`HostKeys`](paritasd::transfers::HostKeys)). Logged in. |
//! | `POST /api/transfers/list` | `{"remote":{…},"password":"…","path":"/"}` ([`Remote`](paritasd::transfers::Remote)): answers `{"entries":[…]}`. Logged in. |
//! | `POST /api/transfers/start` | A [`Transfer`](paritasd::transfers::Transfer): a job of the file browser's. Logged in. |
//! | `POST /api/transfers/plan`, `/plan/forget`, `/plan/run` | A [`Plan`](paritasd::plans::Plan), a transfer on a schedule (its password is kept, and never given out again); `{"name":"…"}` for the others. Logged in. |
//! | `POST /api/packages/install`, `/api/packages/remove` | `{"name":"iperf3"}`. Logged in. |
//! | `GET /api/vms` | `{"vms":{…}}` ([`VmsInfo`](paritasd::vms::VmsInfo)): the virtual machines. Logged in. |
//! | `POST /api/vms` | `{"enabled":true,"location":"disk2"}` (either): turns them on or off, or chooses their data disk. Logged in. |
//! | `GET /api/vms/images` | `{"images":["/mnt/user/isos/…"]}`: the disc images in the shares. Logged in. |
//! | `POST /api/vms/save` | `{"new":true,"spec":{…}}` ([`VmSpec`](paritasd::vms::VmSpec)): makes a machine, or changes one that is off. Logged in. |
//! | `POST /api/vms/remove` | `{"name":"web","disk":false}`: removes one that is off, and its disk if so. Logged in. |
//! | `POST /api/vms/action` | `{"name":"web","action":"start"}` (or another of [`ACTIONS`](paritasd::vms::ACTIONS)). Logged in. |
//! | `POST /api/vms/screen` | `{"name":"web"}`: opens its screen, a VNC connection read and written as a console is; answers `{"id":"3f…"}`. Logged in. |
//! | `GET /api/prefs` | `{"prefs":{…}}` ([`WebPrefs`](paritasd::prefs::WebPrefs)): the page's preferences kept on the server (Getting started hidden, steps skipped). Logged in. |
//! | `POST /api/prefs` | A [`WebPrefs`](paritasd::prefs::WebPrefs), all of it; answers `{"prefs":{…}}`. Logged in. |
//! | `POST /api/notify/test` | `{"settings":{…}}` (unsaved), or `{}` for those saved: sends a test notification to each destination. Logged in. |
//! | `GET /api/disk/<member>` | `{"disk":{…}}` ([`DiskDetail`](paritasd::control::DiskDetail)): a member's disk with its health, history and self-tests; `<member>` as `disk2` or `P`. Logged in. |
//! | `POST /api/disk/acknowledge` | `{"member":"disk4"}`, or with `"undo":true`: acknowledges the disk's warning counts as they are now (they warn again if they grow), or forgets that. Logged in. |
//! | `POST /api/self-tests` | `{"every_days":90}` (7 to 365, or 0 for never): how often each disk of the array tests itself. Logged in. |
//! | `POST /api/disk/self-test` | `{"member":"disk2","test":"short"}` (`long`, `abort`): starts a SMART self-test, or stops it. Logged in. |
//! | `POST /api/format` | `{"member":"disk4","filesystem":"xfs"}`: makes a filesystem on a data disk that has none, and mounts it. Logged in. |
//!
//! Errors are a status code and `{"error":"…"}`.
//!
//! [`ArrayStatus`]: paritasd::control::ArrayStatus
//! [`DiskInfo`]: paritasd::control::DiskInfo
//! [`ShareStatus`]: paritasd::shares::ShareStatus
//! [`ShareConfig`]: paritasd::shares::ShareConfig

use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub mod auth;
pub mod backend;
pub mod certs;
pub mod consoles;
pub mod demo;
mod demo_cache;
mod demo_console;
mod demo_docker;
mod demo_empty;
mod demo_encryption;
mod demo_files;
mod demo_grow;
mod demo_hardware;
mod demo_history;
mod demo_mirror;
mod demo_pools;
mod demo_remotes;
mod demo_sas;
mod demo_snapshots;
mod demo_sums;
mod demo_tailscale;
mod demo_transfers;
mod demo_undelete;
mod demo_ups;
mod demo_usage;
mod demo_vms;
mod demo_wifi;
pub mod diagnostics;
mod qr;
mod roles;
mod server;
pub mod tls;

use auth::{Auth, Login, Seen};
pub use backend::{Backend, EncryptionDone, SocketBackend, StatusResult};
use paritasd::web_users::{Role, may};
use roles::user_of;
pub use server::Web;

const INDEX: &str = include_str!("../assets/index.html");
const APP_JS: &str = include_str!("../assets/app.js");
const MARKDOWN_JS: &str = include_str!("../assets/markdown.js");
const FILES_JS: &str = include_str!("../assets/files.js");
const DOCKER_JS: &str = include_str!("../assets/docker.js");
const DOCKER_TEMPLATES_JS: &str = include_str!("../assets/docker-templates.js");
const CONSOLE_JS: &str = include_str!("../assets/console.js");
const VMS_JS: &str = include_str!("../assets/vms.js");
const NETWORK_JS: &str = include_str!("../assets/network.js");
const REMOTE_JS: &str = include_str!("../assets/remote.js");
const UPS_JS: &str = include_str!("../assets/ups.js");
const CERTIFICATE_JS: &str = include_str!("../assets/certificate.js");
const SAS_JS: &str = include_str!("../assets/sas.js");
const SUMS_JS: &str = include_str!("../assets/sums.js");
const SNAPSHOTS_JS: &str = include_str!("../assets/snapshots.js");
const TRANSFER_JS: &str = include_str!("../assets/transfer.js");
const MIRROR_JS: &str = include_str!("../assets/mirror.js");
const CACHE_JS: &str = include_str!("../assets/cache.js");
const EMPTY_JS: &str = include_str!("../assets/empty.js");
const FSCHECK_JS: &str = include_str!("../assets/fscheck.js");
const CHARTS_JS: &str = include_str!("../assets/charts.js");
const HISTORY_JS: &str = include_str!("../assets/history.js");
const USAGE_JS: &str = include_str!("../assets/usage.js");
const ERASE_JS: &str = include_str!("../assets/erase.js");
const STICK_JS: &str = include_str!("../assets/stick.js");
const GROW_JS: &str = include_str!("../assets/grow.js");
const ARRAYS_JS: &str = include_str!("../assets/arrays.js");
const POOLS_JS: &str = include_str!("../assets/pools.js");
const ENCRYPTION_JS: &str = include_str!("../assets/encryption.js");
const WIFI_JS: &str = include_str!("../assets/wifi.js");
const QUICK_JS: &str = include_str!("../assets/quick.js");
const REMOTES_JS: &str = include_str!("../assets/remotes.js");
const DRIVES_JS: &str = include_str!("../assets/drives.js");
const OPEN_FILES_JS: &str = include_str!("../assets/open-files.js");
const DOUBLES_JS: &str = include_str!("../assets/doubles.js");
const UNDELETE_JS: &str = include_str!("../assets/undelete.js");
const PEOPLE_JS: &str = include_str!("../assets/people.js");
const HARDWARE_JS: &str = include_str!("../assets/hardware.js");
const ASSIGN_JS: &str = include_str!("../assets/assign.js");
const ACTIONS_JS: &str = include_str!("../assets/actions.js");
const THEME_JS: &str = include_str!("../assets/theme.js");
const STYLE: &str = include_str!("../assets/style.css");
const ICON: &str = include_str!("../assets/icon.svg");

/// The session cookie's name.
const COOKIE: &str = "paritas_session";

/// The header carrying the CSRF token.
pub(crate) const CSRF_HEADER: &str = "X-Paritas-CSRF";

/// The header the page sends on requests it makes on its own (polling),
/// which do not count as use for logging out an idle session.
pub(crate) const BACKGROUND_HEADER: &str = "X-Paritas-Background";

/// Largest request body accepted.
pub(crate) const MAX_BODY: u64 = 64 << 10;

/// Where a release zip is uploaded: its body is streamed to a file, not
/// read whole (see [`App::upload_allowed`]).
pub(crate) const UPLOAD_PATH: &str = "/api/update/upload";

/// The largest release uploaded.
pub(crate) const MAX_UPLOAD: u64 = 2 << 30;

/// Where a backup of the stick's settings is uploaded, to be restored; and
/// the largest there is: with encryption, it has 2 MiB and more for each disk.
pub(crate) const STICK_UPLOAD_PATH: &str = "/api/stick/upload";
pub(crate) const MAX_STICK_UPLOAD: u64 = 128 << 20;
/// Where a file is uploaded into a folder, its body streamed (see
/// [`App::file_upload_start`]).
pub(crate) const FILE_UPLOAD_PATH: &str = "/api/files/upload";

/// Where a console's output is streamed from: it stays open while the
/// shell runs. Where it starts is in [`CONSOLE_AT_HEADER`].
pub(crate) const CONSOLE_OUTPUT_PATH: &str = "/api/console/output";
pub(crate) const CONSOLE_AT_HEADER: &str = "X-Paritas-At";

/// Headers sent with every answer.
pub(crate) const SECURITY_HEADERS: [(&str, &str); 4] = [
    (
        "Content-Security-Policy",
        "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("X-Frame-Options", "DENY"),
    ("Referrer-Policy", "no-referrer"),
];

/// A request, as far as [`App::respond`] needs it.
#[derive(Debug, Default)]
pub struct HttpRequest<'a> {
    /// `GET`, `POST`, …
    pub method: &'a str,
    /// The path and query.
    pub url: &'a str,
    /// The `Host` header.
    pub host: Option<&'a str>,
    /// The `Origin` header.
    pub origin: Option<&'a str>,
    /// The `Content-Type` header.
    pub content_type: Option<&'a str>,
    /// The `Cookie` header.
    pub cookie: Option<&'a str>,
    /// The CSRF header.
    pub csrf: Option<&'a str>,
    /// The body.
    pub body: &'a [u8],
    /// Who sent it, for the log.
    pub remote: Option<SocketAddr>,
    /// Sent by the page on its own (polling), not for something a person
    /// did: it does not keep the session alive.
    pub background: bool,
    /// The name of whoever is logged in, if they have one: for the log, found
    /// out by [`App::gate`], never taken from the request.
    pub who: Option<&'a str>,
}

/// An answer, before it is sent.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    /// HTTP status code.
    pub status: u16,
    /// Its `Content-Type`.
    pub content_type: &'static str,
    /// Its body.
    pub body: Vec<u8>,
    /// A `Set-Cookie` header, if any.
    pub set_cookie: Option<String>,
    /// A file name to save the body as (a download), if any.
    pub download: Option<String>,
    /// Shown in the browser rather than saved (an image's thumbnail).
    pub inline: bool,
    /// A file whose contents are the body, sent as they are read.
    pub stream: Option<Box<Stream>>,
}

/// A part of a file being uploaded into a folder.
#[derive(Debug)]
pub(crate) struct Upload {
    /// For whom, with their rights only.
    who: Option<String>,
    place: String,
    path: String,
    name: String,
    temp: String,
    conflict: paritasd::files::Conflict,
    /// The whole file's size.
    size: u64,
    /// Where this part starts.
    offset: u64,
}

/// What a download reads from.
pub type Reader = Box<dyn std::io::Read + Send>;

/// A file sent as the body of a [`Reply`].
pub struct Stream {
    /// The file, read from its start.
    pub file: Reader,
    /// Its size, if known (a zip made as it is sent is not).
    pub bytes: Option<u64>,
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Stream({:?} bytes)", self.bytes)
    }
}

impl PartialEq for Stream {
    fn eq(&self, other: &Stream) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for Stream {}

/// The value of a `Content-Disposition` header saving as `name`: an ASCII
/// name for old browsers, and the name itself (RFC 6266).
pub(crate) fn disposition(name: &str, inline: bool) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let kind = if inline { "inline" } else { "attachment" };
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// The parameters of a URL's query, decoded.
pub(crate) fn query(url: &str) -> Vec<(String, String)> {
    let Some((_, q)) = url.split_once('?') else {
        return Vec::new();
    };
    let q = q.split('#').next().unwrap_or("");
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (unpercent(k), unpercent(v))
        })
        .collect()
}

fn unpercent(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 3 <= bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(a), Some(b)) => {
                        out.push(a * 16 + b);
                        i += 3;
                        continue;
                    }
                    _ => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of `key` in a query.
fn param<'q>(q: &'q [(String, String)], key: &str) -> Option<&'q str> {
    q.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// The type a file is shown inline as, by its name: images only (never
/// HTML or SVG, which could run scripts).
fn inline_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        _ => return None,
    })
}

impl Reply {
    fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Reply {
        Reply {
            status,
            content_type,
            body: body.into(),
            set_cookie: None,
            download: None,
            inline: false,
            stream: None,
        }
    }

    fn json(status: u16, value: Value) -> Reply {
        Reply::new(status, "application/json", value.to_string())
    }

    pub(crate) fn error(status: u16, why: &str) -> Reply {
        Reply::json(status, json!({ "error": why }))
    }

    fn done(result: Result<String, String>) -> Reply {
        match result {
            Ok(message) => Reply::json(200, json!({ "done": message })),
            Err(why) => Reply::error(409, &why),
        }
    }

    fn with_cookie(mut self, cookie: String) -> Reply {
        self.set_cookie = Some(cookie);
        self
    }
}

/// Bytes from their hex digits.
fn from_hex(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

/// The parts of the settings named.
fn parts_of(names: Vec<&str>) -> Result<Vec<paritasd::stick::Part>, String> {
    names
        .into_iter()
        .map(paritasd::stick::Part::parse)
        .collect()
}

/// Seconds since 1970.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Today's date in UTC, as `YYYY-MM-DD`.
fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // Days since 1970 to a civil date (Howard Hinnant's algorithm).
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Whether a `Host` header names this machine's loopback interface.
fn is_local_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "::1"
}

/// The session token in a `Cookie` header.
fn session_cookie(cookie: &str) -> Option<&str> {
    cookie
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value)
        .filter(|v| !v.is_empty())
}

fn cookie(value: &str, max_age: u64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}")
}

fn log(req: &HttpRequest, what: &str) {
    let from = req
        .remote
        .map_or_else(String::new, |a| format!(" from {}", a.ip()));
    let who = req.who.map_or_else(String::new, |w| format!(" by {w}"));
    eprintln!("paritas web: {what}{who}{from}");
}

/// The web interface's logic, apart from HTTP itself.
pub struct App<'a> {
    backend: &'a dyn Backend,
    auth: Auth,
    /// Listening on loopback: check `Host`, and allow logging in.
    local: bool,
    /// Served over HTTPS: allow logging in, and mark the cookie `Secure`.
    tls: bool,
    demo: bool,
    /// The Console page's terminals.
    consoles: consoles::Consoles,
    /// Browsers are told to use HTTPS only (HSTS): with a certificate they
    /// trust, never a self-signed one, which they could no longer accept.
    pub(crate) hsts: bool,
    /// The certificate it is served with, if that can be changed here: not
    /// without HTTPS, nor with one given at the start.
    certs: Option<std::sync::Arc<certs::Certs>>,
}

/// The `Strict-Transport-Security` header sent with [`App::with_hsts`]: a
/// year, this host only.
pub(crate) const HSTS: (&str, &str) = ("Strict-Transport-Security", "max-age=31536000");

impl<'a> App<'a> {
    /// The interface for `backend`, with logins checked by `auth`. `local`
    /// says the server listens on loopback only, `tls` that it serves
    /// HTTPS.
    pub fn new(
        backend: &'a dyn Backend,
        auth: Auth,
        local: bool,
        tls: bool,
        demo: bool,
    ) -> App<'a> {
        // How long logins last, if the server can say yet (the page reads
        // the preferences, which applies them, as soon as it opens).
        if let Ok(p) = backend.web_prefs() {
            auth.set_logout_after(p.logout_after_minutes);
        }
        App {
            backend,
            auth,
            local,
            tls,
            demo,
            consoles: consoles::Consoles::default(),
            hsts: false,
            certs: None,
        }
    }

    /// Lets the certificate be changed on the page.
    pub fn with_certs(mut self, certs: Option<std::sync::Arc<certs::Certs>>) -> App<'a> {
        self.certs = certs;
        self
    }

    /// Tells browsers to use HTTPS only (see [`HSTS`]): for a certificate
    /// they trust (see [`tls::Tls::trusted`]).
    pub fn with_hsts(mut self, on: bool) -> App<'a> {
        self.hsts = on && self.tls;
        self
    }

    /// Whether logging in is possible: over HTTPS, or on localhost.
    fn logins_allowed(&self) -> bool {
        self.local || self.tls
    }

    /// Answers one request.
    pub fn respond(&self, req: &HttpRequest) -> Reply {
        if self.local && !req.host.is_some_and(is_local_host) {
            return Reply::error(403, "use http://localhost/ to reach this page");
        }
        let path = req.url.split(['?', '#']).next().unwrap_or("");
        let body = match req.method {
            "GET" | "HEAD" => Value::Null,
            "POST" => match self.check_post(req) {
                Err(reply) => return reply,
                Ok(body) => body,
            },
            _ => return Reply::error(405, "use GET or POST"),
        };
        let seen = match self.gate(req, path, &body) {
            Ok(seen) => seen,
            Err(reply) => return reply,
        };
        let req = &HttpRequest {
            who: seen.as_ref().and_then(|s| s.who.as_deref()),
            ..*req
        };
        if req.method == "POST" {
            self.post(path, req, &body, seen.as_ref())
        } else {
            self.get(path, req, seen.as_ref())
        }
    }

    fn get(&self, path: &str, req: &HttpRequest, seen: Option<&Seen>) -> Reply {
        match path {
            "/" | "/index.html" => Reply::new(200, "text/html; charset=utf-8", INDEX),
            "/app.js" => Reply::new(200, "text/javascript; charset=utf-8", APP_JS),
            "/markdown.js" => Reply::new(200, "text/javascript; charset=utf-8", MARKDOWN_JS),
            "/files.js" => Reply::new(200, "text/javascript; charset=utf-8", FILES_JS),
            "/docker.js" => Reply::new(200, "text/javascript; charset=utf-8", DOCKER_JS),
            "/console.js" => Reply::new(200, "text/javascript; charset=utf-8", CONSOLE_JS),
            "/vms.js" => Reply::new(200, "text/javascript; charset=utf-8", VMS_JS),
            "/network.js" => Reply::new(200, "text/javascript; charset=utf-8", NETWORK_JS),
            "/remote.js" => Reply::new(200, "text/javascript; charset=utf-8", REMOTE_JS),
            "/ups.js" => Reply::new(200, "text/javascript; charset=utf-8", UPS_JS),
            "/certificate.js" => Reply::new(200, "text/javascript; charset=utf-8", CERTIFICATE_JS),
            "/sas.js" => Reply::new(200, "text/javascript; charset=utf-8", SAS_JS),
            "/charts.js" => Reply::new(200, "text/javascript; charset=utf-8", CHARTS_JS),
            "/history.js" => Reply::new(200, "text/javascript; charset=utf-8", HISTORY_JS),
            "/usage.js" => Reply::new(200, "text/javascript; charset=utf-8", USAGE_JS),
            "/sums.js" => Reply::new(200, "text/javascript; charset=utf-8", SUMS_JS),
            "/snapshots.js" => Reply::new(200, "text/javascript; charset=utf-8", SNAPSHOTS_JS),
            "/transfer.js" => Reply::new(200, "text/javascript; charset=utf-8", TRANSFER_JS),
            "/mirror.js" => Reply::new(200, "text/javascript; charset=utf-8", MIRROR_JS),
            "/docker-templates.js" => {
                Reply::new(200, "text/javascript; charset=utf-8", DOCKER_TEMPLATES_JS)
            }
            "/cache.js" => Reply::new(200, "text/javascript; charset=utf-8", CACHE_JS),
            "/empty.js" => Reply::new(200, "text/javascript; charset=utf-8", EMPTY_JS),
            "/fscheck.js" => Reply::new(200, "text/javascript; charset=utf-8", FSCHECK_JS),
            "/erase.js" => Reply::new(200, "text/javascript; charset=utf-8", ERASE_JS),
            "/stick.js" => Reply::new(200, "text/javascript; charset=utf-8", STICK_JS),
            "/grow.js" => Reply::new(200, "text/javascript; charset=utf-8", GROW_JS),
            "/arrays.js" => Reply::new(200, "text/javascript; charset=utf-8", ARRAYS_JS),
            "/pools.js" => Reply::new(200, "text/javascript; charset=utf-8", POOLS_JS),
            "/wifi.js" => Reply::new(200, "text/javascript; charset=utf-8", WIFI_JS),
            "/encryption.js" => Reply::new(200, "text/javascript; charset=utf-8", ENCRYPTION_JS),
            "/quick.js" => Reply::new(200, "text/javascript; charset=utf-8", QUICK_JS),
            "/remotes.js" => Reply::new(200, "text/javascript; charset=utf-8", REMOTES_JS),
            "/drives.js" => Reply::new(200, "text/javascript; charset=utf-8", DRIVES_JS),
            "/open-files.js" => Reply::new(200, "text/javascript; charset=utf-8", OPEN_FILES_JS),
            "/doubles.js" => Reply::new(200, "text/javascript; charset=utf-8", DOUBLES_JS),
            "/people.js" => Reply::new(200, "text/javascript; charset=utf-8", PEOPLE_JS),
            "/undelete.js" => Reply::new(200, "text/javascript; charset=utf-8", UNDELETE_JS),
            "/hardware.js" => Reply::new(200, "text/javascript; charset=utf-8", HARDWARE_JS),
            "/assign.js" => Reply::new(200, "text/javascript; charset=utf-8", ASSIGN_JS),
            "/actions.js" => Reply::new(200, "text/javascript; charset=utf-8", ACTIONS_JS),
            "/theme.js" => Reply::new(200, "text/javascript; charset=utf-8", THEME_JS),
            "/style.css" => Reply::new(200, "text/css; charset=utf-8", STYLE),
            "/icon.svg" => Reply::new(200, "image/svg+xml", ICON),
            // Nothing about the system is shown without a login: only the
            // page itself, and the session (whether one can log in).
            "/api/status" if self.logged_in(req).is_none() => Reply::error(401, "log in first"),
            "/api/status" => match self.backend.status() {
                Ok(Some(s)) => Reply::json(200, json!({ "running": true, "status": s })),
                Ok(None) => match self.backend.stopped() {
                    Ok(stopped) => {
                        Reply::json(200, json!({ "running": false, "stopped": stopped }))
                    }
                    Err(why) => Reply::error(502, &why),
                },
                Err(why) => Reply::error(502, &why),
            },
            "/api/session" => self.session_info(req),
            "/api/acme" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.acme() {
                    Ok(a) => Reply::json(200, json!({ "acme": a })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/certificate" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => Reply::json(
                    200,
                    json!({
                        "https": self.tls || self.demo,
                        "certificate": self.certs.as_ref().map(|c| c.status()),
                    }),
                ),
            },
            "/api/disks" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.disks() {
                    Ok(disks) => Reply::json(200, json!({ "disks": disks })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/update" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.update() {
                    Ok(s) => Reply::json(200, json!({ "update": s })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/update/releases" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.releases() {
                    Ok(r) => Reply::json(200, json!({ "releases": r })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/stick" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.stick() {
                    Ok(stick) => Reply::json(200, json!({ "stick": stick })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            // The stick's settings as a tar archive. Password hashes and
            // keys are in it: logged in only, and logged.
            "/api/stick/archive" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.stick_archive() {
                    Ok(data) => {
                        log(req, "download a backup of the stick's settings");
                        let mut r = Reply::new(200, "application/x-tar", data);
                        r.download = Some(format!("paritas-settings-{}.tar", today()));
                        r
                    }
                    Err(why) => Reply::error(502, &why),
                },
            },
            // The logs, logged in only: they say much about the system.
            "/api/logs" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.logs() {
                    Ok(logs) => Reply::json(200, json!({ "logs": logs })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            // Hardware and diagnostics: logged in only, as the logs.
            "/api/hardware" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.hardware() {
                    Ok(hw) => Reply::json(200, json!({ "hardware": hw })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/arrays" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.arrays() {
                    Ok(a) => Reply::json(200, json!({ "arrays": a })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/undelete" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => {
                    let q = query(req.url);
                    let filter = param(&q, "filter").unwrap_or_default();
                    match self.backend.undelete(filter) {
                        Ok(page) => Reply::json(200, json!({ "undelete": page })),
                        Err(why) => Reply::error(502, &why),
                    }
                }
            },
            "/api/share/doubles" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.doubles("show") {
                    Ok(d) => Reply::json(200, json!({ "doubles": d })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/open-files" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.open_files() {
                    Ok(o) => Reply::json(200, json!({ "open": o })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/drives" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.drives() {
                    Ok(t) => Reply::json(200, json!({ "drives": t })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/hardware/kernel-log" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.kernel_log() {
                    Ok(log) => Reply::json(200, json!({ "log": log })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/diagnostics" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => {
                    log(req, "make the diagnostics report");
                    let text = diagnostics::report(self.backend, &[]);
                    let mut r = Reply::new(200, "text/plain; charset=utf-8", text);
                    r.download = Some(format!("paritas-diagnostics-{}.txt", today()));
                    r
                }
            },
            "/api/logs/current" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.current_log() {
                    Ok(text) => {
                        let mut r = Reply::new(200, "text/plain; charset=utf-8", text);
                        r.download = Some(format!("paritas-log-{}.txt", today()));
                        r
                    }
                    Err(why) => Reply::error(502, &why),
                },
            },
            p if p.starts_with("/api/logs/") => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => {
                    let name = &p["/api/logs/".len()..];
                    match self.backend.log_file(name) {
                        Ok(data) => {
                            let kind = if name.ends_with(".gz") {
                                "application/gzip"
                            } else {
                                "text/plain; charset=utf-8"
                            };
                            let mut r = Reply::new(200, kind, data);
                            r.download = Some(format!("paritas-{name}"));
                            r
                        }
                        Err(why) if why.ends_with("no such log") => Reply::error(404, &why),
                        Err(why) => Reply::error(502, &why),
                    }
                }
            },
            "/api/files/roots"
            | "/api/files/list"
            | "/api/files/jobs"
            | "/api/files/download"
            | "/api/files/zip"
            | "/api/files/where"
            | "/api/files/upload"
                if self.logged_in(req).is_none() =>
            {
                Reply::error(401, "log in first")
            }
            "/api/files/roots" => match self.backend.file_roots() {
                Ok(r) => Reply::json(200, json!({ "roots": self.roots_for(seen, r) })),
                Err(why) => Reply::error(502, &why),
            },
            "/api/files/list" => {
                let q = query(req.url);
                let (Some(place), path) = (param(&q, "place"), param(&q, "path").unwrap_or(""))
                else {
                    return Reply::error(400, "give place");
                };
                match self.backend.list_files(user_of(seen), place, path) {
                    Ok(e) => Reply::json(200, json!({ "entries": e })),
                    Err(why) => Reply::error(409, &why),
                }
            }
            "/api/files/jobs" => match self.backend.file_jobs() {
                Ok(j) => {
                    let j = self.jobs_for(seen, j);
                    Reply::json(200, json!({ "jobs": j, "now": unix_now() }))
                }
                Err(why) => Reply::error(502, &why),
            },
            "/api/files/where" => {
                let q = query(req.url);
                let (Some(place), Some(path)) = (param(&q, "place"), param(&q, "path")) else {
                    return Reply::error(400, "give place and path");
                };
                match self.backend.locate_file(place, path) {
                    Ok(r) => Reply::json(200, json!({ "roots": r })),
                    Err(why) => Reply::error(409, &why),
                }
            }
            "/api/files/zip" => {
                let q = query(req.url);
                let place = param(&q, "place");
                let items: Vec<String> = q
                    .iter()
                    .filter(|(k, _)| k == "item")
                    .map(|(_, v)| v.clone())
                    .collect();
                let Some(place) = place.filter(|_| !items.is_empty()) else {
                    return Reply::error(400, "give place and item");
                };
                match self.backend.open_zip(user_of(seen), place, &items) {
                    Ok((file, name)) => {
                        log(
                            req,
                            &format!("download {} item(s) of {place} as {name}", items.len()),
                        );
                        let mut r = Reply::new(200, "application/zip", Vec::new());
                        r.download = Some(name);
                        r.stream = Some(Box::new(Stream { file, bytes: None }));
                        r
                    }
                    Err(why) => Reply::error(409, &why),
                }
            }
            "/api/files/upload" => {
                // How much of an upload not finished has come.
                let q = query(req.url);
                let (Some(place), Some(id)) = (param(&q, "place"), param(&q, "id")) else {
                    return Reply::error(400, "give place and id");
                };
                match self.backend.resume_upload(user_of(seen), place, id) {
                    Ok((_, received)) => {
                        Reply::json(200, json!({ "id": id, "received": received }))
                    }
                    Err(why) => Reply::error(404, &why),
                }
            }
            "/api/files/download" => {
                let q = query(req.url);
                let (Some(place), Some(path)) = (param(&q, "place"), param(&q, "path")) else {
                    return Reply::error(400, "give place and path");
                };
                match self.backend.open_file(user_of(seen), place, path) {
                    Ok((file, name, bytes)) => {
                        let shown = param(&q, "inline") == Some("1");
                        let kind = match inline_type(&name) {
                            Some(t) if shown => t,
                            _ => "application/octet-stream",
                        };
                        let mut r = Reply::new(200, kind, Vec::new());
                        r.inline = shown && kind != "application/octet-stream";
                        r.download = Some(name);
                        r.stream = Some(Box::new(Stream {
                            file,
                            bytes: Some(bytes),
                        }));
                        r
                    }
                    Err(why) => Reply::error(409, &why),
                }
            }
            "/api/docker" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.docker() {
                    Ok(info) => Reply::json(200, json!({ "docker": info })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/share/snapshots" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match param(&query(req.url), "share") {
                    None => Reply::error(400, "give share"),
                    Some(share) => match self.backend.snapshots(share) {
                        Ok(s) => Reply::json(200, json!({ "snapshots": s })),
                        Err(why) => Reply::error(409, &why),
                    },
                },
            },
            "/api/docker/compose" | "/api/docker/env" | "/api/docker/logs" => {
                match self.logged_in(req) {
                    None => Reply::error(401, "log in first"),
                    Some(_) => {
                        let q = query(req.url);
                        let Some(name) = param(&q, "name") else {
                            return Reply::error(400, "give name");
                        };
                        if path == "/api/docker/compose" {
                            match self.backend.compose_file(name) {
                                Ok(t) => Reply::json(200, json!({ "name": name, "compose": t })),
                                Err(why) => Reply::error(409, &why),
                            }
                        } else if path == "/api/docker/env" {
                            match self.backend.project_env(name) {
                                Ok(t) => Reply::json(200, json!({ "name": name, "env": t })),
                                Err(why) => Reply::error(409, &why),
                            }
                        } else {
                            let lines = param(&q, "lines")
                                .and_then(|l| l.parse().ok())
                                .unwrap_or(200);
                            match self.backend.project_logs(name, lines) {
                                Ok(t) => Reply::json(200, json!({ "name": name, "logs": t })),
                                Err(why) => Reply::error(409, &why),
                            }
                        }
                    }
                }
            }
            "/api/console" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => {
                    let owner = req.cookie.and_then(session_cookie).unwrap_or("");
                    let open = self.consoles.of(owner);
                    let shells: Vec<&String> = open
                        .iter()
                        .filter(|(_, c)| c.is_none())
                        .map(|(id, _)| id)
                        .collect();
                    let containers: Vec<Value> = open
                        .iter()
                        .filter_map(|(id, c)| {
                            let (name, root) = c.as_ref()?;
                            Some(json!({ "id": id, "name": name, "root": root }))
                        })
                        .collect();
                    Reply::json(200, json!({ "consoles": shells, "containers": containers }))
                }
            },
            "/api/packages" | "/api/tailscale" | "/api/wifi" | "/api/allowlist" | "/api/spinup"
            | "/api/pools" | "/api/encryption" | "/api/remotes" | "/api/transfers"
            | "/api/checksums" | "/api/sas" | "/api/ups" | "/api/usage" | "/api/vms"
            | "/api/vms/images" | "/api/mirror" => {
                if self.logged_in(req).is_none() {
                    return Reply::error(401, "log in first");
                }
                let answer = match path {
                    "/api/packages" => self.backend.packages().map(|p| json!({ "packages": p })),
                    "/api/tailscale" => self.backend.tailscale().map(|t| json!({ "tailscale": t })),
                    "/api/wifi" => self.backend.wifi().map(|w| json!({ "wifi": w })),
                    "/api/pools" => self.backend.pools().map(|p| json!({ "pools": p })),
                    "/api/encryption" => self
                        .backend
                        .encryption()
                        .map(|e| json!({ "encryption": e })),
                    "/api/remotes" => self.backend.remotes().map(|r| json!({ "remotes": r })),
                    "/api/spinup" => self.backend.spin_up().map(|s| json!({ "spinup": s })),
                    "/api/allowlist" => self.backend.allowlist().map(|a| json!({ "allowlist": a })),
                    "/api/checksums" => self.backend.checksums().map(|c| json!({ "checksums": c })),
                    "/api/sas" => self.backend.sas().map(|s| json!({ "sas": s })),
                    "/api/mirror" => Ok(self.mirror()),
                    "/api/ups" => self.backend.ups().map(|u| json!({ "ups": u })),
                    "/api/usage" => self.backend.usage().map(|u| json!({ "usage": u })),
                    "/api/transfers" => self.backend.transfers().map(|t| json!({ "transfers": t })),
                    "/api/vms" => self.backend.vms().map(|v| json!({ "vms": v })),
                    _ => self.backend.vm_images().map(|i| json!({ "images": i })),
                };
                match answer {
                    Ok(v) => Reply::json(200, v),
                    Err(why) => Reply::error(502, &why),
                }
            }
            "/api/history" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => {
                    let q = query(req.url);
                    let range = param(&q, "range").unwrap_or("hour");
                    let Some(range) = paritasd::history::Range::parse(range) else {
                        return Reply::error(400, "range is hour or day");
                    };
                    match self.backend.history(range) {
                        Ok(h) => Reply::json(200, json!({ "history": h })),
                        Err(why) => Reply::error(502, &why),
                    }
                }
            },
            "/api/docker/objects" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.docker_objects() {
                    Ok(o) => Reply::json(200, json!({ "objects": o })),
                    Err(why) => Reply::error(409, &why),
                },
            },
            "/api/docker/images" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.docker_images() {
                    Ok(i) => Reply::json(200, json!({ "images": i })),
                    Err(why) => Reply::error(409, &why),
                },
            },
            "/api/docker/container" | "/api/docker/container/logs" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => {
                    let q = query(req.url);
                    let Some(name) = param(&q, "name") else {
                        return Reply::error(400, "give name");
                    };
                    if path == "/api/docker/container" {
                        match self.backend.container_detail(name) {
                            Ok(d) => Reply::json(200, json!({ "container": d })),
                            Err(why) => Reply::error(409, &why),
                        }
                    } else {
                        let lines = param(&q, "lines")
                            .and_then(|l| l.parse().ok())
                            .unwrap_or(200);
                        match self.backend.container_logs(name, lines) {
                            Ok(t) => Reply::json(200, json!({ "name": name, "logs": t })),
                            Err(why) => Reply::error(409, &why),
                        }
                    }
                }
            },
            "/api/system" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.system() {
                    Ok(info) => Reply::json(200, json!({ "system": info })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/users" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.users() {
                    Ok(users) => Reply::json(
                        200,
                        json!({
                            "users": users,
                            "user_shares": self.backend.user_shares().ok().flatten(),
                            "web": self.auth.users().unwrap_or_default(),
                        }),
                    ),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/notifications" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.notifications() {
                    Ok(list) => Reply::json(200, json!(list)),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/prefs" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.web_prefs() {
                    Ok(p) => {
                        self.auth.set_logout_after(p.logout_after_minutes);
                        Reply::json(200, json!({ "prefs": p }))
                    }
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/notify" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.notify_settings() {
                    Ok(info) => Reply::json(200, json!({ "notify": info })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            p if p.starts_with("/api/disk/")
                && p != "/api/disk/self-test"
                && p != "/api/disk/acknowledge" =>
            {
                match self.logged_in(req) {
                    None => Reply::error(401, "log in first"),
                    Some(_) => match self.backend.disk_detail(&p["/api/disk/".len()..]) {
                        Ok(d) => Reply::json(200, json!({ "disk": d })),
                        Err(why) => Reply::error(502, &why),
                    },
                }
            }
            "/api/shares" if self.logged_in(req).is_none() => Reply::error(401, "log in first"),
            "/api/shares" => match self.backend.shares() {
                Ok(Some(s)) => Reply::json(200, json!({ "running": true, "shares": s })),
                Ok(None) => Reply::json(200, json!({ "running": false, "shares": [] })),
                Err(why) => Reply::error(502, &why),
            },
            "/api/login"
            | "/api/setup"
            | "/api/system/clock"
            | "/api/logout"
            | "/api/logout/all"
            | "/api/password"
            | "/api/two-step/new"
            | "/api/two-step/on"
            | "/api/two-step/off"
            | "/api/certificate/remove"
            | "/api/acme/forget"
            | "/api/replace"
            | "/api/create"
            | "/api/add"
            | "/api/trust"
            | "/api/check"
            | "/api/stop"
            | "/api/start"
            | "/api/detach"
            | "/api/rescan"
            | "/api/format"
            | "/api/share"
            | "/api/share/remove"
            | "/api/user/add"
            | "/api/user/password"
            | "/api/user/remove"
            | "/api/user/shares"
            | "/api/user/web"
            | "/api/files/folder"
            | "/api/files/rename"
            | "/api/files/op"
            | "/api/files/cancel"
            | "/api/files/undo"
            | "/api/files/fetch"
            | "/api/files/write"
            | "/api/files/upload/abort"
            | "/api/disk/mount"
            | "/api/disk/unmount"
            | "/api/system/root-password"
            | "/api/system/network/confirm"
            | "/api/system/network/revert"
            | "/api/docker/project"
            | "/api/docker/project/remove"
            | "/api/docker/updates"
            | "/api/docker/registry"
            | "/api/docker/registry/remove"
            | "/api/docker/project/action"
            | "/api/docker/container/action"
            | "/api/docker/network"
            | "/api/docker/network/remove"
            | "/api/docker/volume"
            | "/api/docker/volume/remove"
            | "/api/docker/image/remove"
            | "/api/docker/images/prune"
            | "/api/self-tests"
            | "/api/console/open"
            | "/api/console/switch"
            | "/api/console/input"
            | "/api/console/resize"
            | "/api/console/close"
            | "/api/packages/install"
            | "/api/packages/remove"
            | "/api/mirror/key"
            | "/api/mirror/enter"
            | "/api/mirror/accept"
            | "/api/mirror/forget"
            | "/api/mirror/copy"
            | "/api/mirror/copy/forget"
            | "/api/mirror/copy/run"
            | "/api/mirror/versions"
            | "/api/mirror/restore"
            | "/api/mirror/receiving"
            | "/api/mirror/invite"
            | "/api/mirror/removes"
            | "/api/mirror/settle"
            | "/api/mirror/end"
            | "/api/tailscale/login"
            | "/api/tailscale/logout"
            | "/api/transfers/save"
            | "/api/transfers/forget"
            | "/api/transfers/key"
            | "/api/transfers/identify"
            | "/api/transfers/list"
            | "/api/transfers/start"
            | "/api/transfers/plan"
            | "/api/transfers/plan/forget"
            | "/api/transfers/plan/run"
            | "/api/vms/save"
            | "/api/vms/remove"
            | "/api/vms/action"
            | "/api/vms/screen"
            | "/api/cache"
            | "/api/cache/mirror"
            | "/api/cache/remove"
            | "/api/cache/settings"
            | "/api/cache/mover"
            | "/api/empty"
            | "/api/take-out"
            | "/api/grow"
            | "/api/notifications/read"
            | "/api/notifications/clear"
            | "/api/notify/test"
            | "/api/disk/self-test"
            | "/api/disk/acknowledge" => Reply::error(405, "use POST"),
            _ => Reply::error(404, "not found"),
        }
    }

    /// The CSRF token of the request's session, if it has a live one.
    /// Changes the virtual machines, or opens one's screen.
    fn vms_post(&self, path: &str, req: &HttpRequest, body: &Value) -> Reply {
        if path == "/api/vms" {
            let enabled = body["enabled"].as_bool();
            let location = body["location"].as_str().map(str::to_string);
            if enabled.is_none() && location.is_none() {
                return Reply::error(400, "give enabled or location");
            }
            log(
                req,
                &format!("change virtual machines: on {enabled:?}, disks on {location:?}"),
            );
            return Reply::done(self.backend.set_vms(enabled, location));
        }
        if path == "/api/vms/save" {
            let spec = match serde_json::from_value::<paritasd::vms::VmSpec>(body["spec"].clone()) {
                Ok(s) => s,
                Err(e) => return Reply::error(400, &format!("spec: {e}")),
            };
            log(req, &format!("save the virtual machine {}", spec.name));
            let new = body["new"].as_bool().unwrap_or(false);
            return Reply::done(self.backend.save_vm(spec, new));
        }
        let Some(name) = body["name"].as_str() else {
            return Reply::error(400, "give name");
        };
        match path {
            "/api/vms/remove" => {
                let disk = body["disk"].as_bool().unwrap_or(false);
                log(
                    req,
                    &format!(
                        "remove the virtual machine {name}{}",
                        if disk { ", and its disk" } else { "" }
                    ),
                );
                Reply::done(self.backend.remove_vm(name, disk))
            }
            "/api/vms/action" => {
                let Some(action) = body["action"].as_str() else {
                    return Reply::error(400, "give action");
                };
                log(req, &format!("{action} the virtual machine {name}"));
                Reply::done(self.backend.vm_action(name, action))
            }
            _ => {
                let owner = req.cookie.and_then(session_cookie).unwrap_or("");
                let opened = self.consoles.add(owner, consoles::Kind::Screen, None, || {
                    self.backend.open_vm_screen(name)
                });
                match opened {
                    Ok(id) => {
                        log(req, &format!("open the screen of {name}"));
                        Reply::json(200, json!({ "id": id }))
                    }
                    Err(why) => Reply::error(409, &why),
                }
            }
        }
    }

    /// Connects to other computers, and copies files from and to them.
    /// What is logged names them, never a password.
    /// Mirror Backup, both ways; or why it is not there.
    fn mirror(&self) -> Value {
        use paritasd::control::Request;
        let sending = self.backend.mirror(Request::MirrorSending);
        let receiving = self.backend.mirror(Request::MirrorReceiving);
        match (sending, receiving) {
            (Ok(sending), Ok(receiving)) => {
                json!({ "sending": sending, "receiving": receiving })
            }
            (Err(why), _) | (_, Err(why)) => json!({ "unavailable": why }),
        }
    }

    /// Requests about Mirror Backup. The key and an invitation are answered,
    /// and never written to the log.
    fn mirror_post(&self, path: &str, req: &HttpRequest, body: &Value) -> Reply {
        use paritasd::control::Request;
        let text = |k: &str| body[k].as_str().map(str::to_string);
        let given = |k: &str| text(k).ok_or_else(|| format!("give {k}"));
        let asked = || -> Result<(Request, String), String> {
            Ok(match path {
                "/api/mirror/key" => (Request::MirrorKey, "show the key of Mirror Backup".into()),
                "/api/mirror/enter" => (
                    Request::EnterMirrorKey { key: given("key")? },
                    "enter the key of Mirror Backup".into(),
                ),
                "/api/mirror/accept" => (
                    Request::AcceptMirror {
                        invitation: given("invitation")?,
                    },
                    "accept an invitation of Mirror Backup".into(),
                ),
                "/api/mirror/forget" => {
                    let name = given("name")?;
                    let what = format!("send no more copies to {name}");
                    (Request::ForgetMirror { name }, what)
                }
                "/api/mirror/copy" => {
                    let copy: paritasd::mirror_backup::sending::Copy =
                        serde_json::from_value(body.clone()).map_err(|e| e.to_string())?;
                    let what = format!("send share {:?} to {}", copy.share, copy.to);
                    (Request::SaveMirrorCopy { copy }, what)
                }
                "/api/mirror/copy/forget" => {
                    let (share, to) = (given("share")?, given("to")?);
                    let what = format!("send share {share:?} no more");
                    (Request::ForgetMirrorCopy { share, to }, what)
                }
                "/api/mirror/copy/run" => {
                    let (share, to) = (given("share")?, given("to")?);
                    let what = format!("send share {share:?} now");
                    (Request::SendMirrorCopy { share, to }, what)
                }
                "/api/mirror/versions" => (
                    Request::MirrorVersions {
                        share: text("share"),
                        to: given("to")?,
                    },
                    String::new(),
                ),
                "/api/mirror/restore" => {
                    let (version, into) = (given("version")?, given("into")?);
                    let what = format!("get version {version} back into share {into:?}");
                    let restore = Request::RestoreMirror {
                        to: given("to")?,
                        version,
                        path: text("path").unwrap_or_default(),
                        into,
                    };
                    (restore, what)
                }
                "/api/mirror/receiving" => {
                    let settings: paritasd::mirror_backup::receiving::ReceivingSettings =
                        serde_json::from_value(body.clone()).map_err(|e| e.to_string())?;
                    let on = if settings.enabled { "on" } else { "off" };
                    let what = format!("take copies of other servers in: {on}");
                    (Request::SetMirrorReceiving { settings }, what)
                }
                "/api/mirror/invite" => {
                    let label = given("label")?;
                    let what = format!("invite the server {label:?}");
                    let invite = Request::InviteMirror {
                        label,
                        again: text("again"),
                        removes: body["removes"] == true,
                    };
                    (invite, what)
                }
                "/api/mirror/removes" => {
                    let (name, removes) = (given("name")?, body["removes"] == true);
                    let may = if removes { "may" } else { "may not" };
                    let what = format!("{name} {may} remove its old copies");
                    (Request::LetMirrorRemove { name, removes }, what)
                }
                "/api/mirror/settle" => {
                    let (name, bring_back) = (given("name")?, body["bring_back"] == true);
                    let how = if bring_back { "bring back" } else { "agree to" };
                    let what = format!("{how} what was removed of {name}");
                    (Request::SettleMirror { name, bring_back }, what)
                }
                _ => {
                    let (name, delete) = (given("name")?, body["delete"] == true);
                    let more = if delete {
                        ", and delete its copies"
                    } else {
                        ""
                    };
                    let what = format!("take no more copies of {name}{more}");
                    (Request::EndMirror { name, delete }, what)
                }
            })
        };
        let (ask, what) = match asked() {
            Ok(a) => a,
            Err(e) => return Reply::error(400, &e),
        };
        if !what.is_empty() {
            log(req, &what);
        }
        match self.backend.mirror(ask) {
            Ok(v) if v.get("done").is_some() => Reply::json(200, v),
            Ok(v) => {
                let name = match path {
                    "/api/mirror/key" => "key",
                    "/api/mirror/invite" => "invitation",
                    _ => "versions",
                };
                Reply::json(200, json!({ name: v }))
            }
            Err(why) => Reply::error(409, &why),
        }
    }

    fn transfers_post(&self, path: &str, req: &HttpRequest, body: &Value) -> Reply {
        use paritasd::transfers::{Connection, Direction, Remote, Transfer};
        let bad = |e: serde_json::Error| Reply::error(400, &e.to_string());
        let port = body["port"].as_u64().and_then(|p| u16::try_from(p).ok());
        match path {
            "/api/transfers/save" => match serde_json::from_value::<Connection>(body.clone()) {
                Ok(c) => {
                    log(req, &format!("keep the connection {}", c.name));
                    Reply::done(self.backend.save_connection(c))
                }
                Err(e) => bad(e),
            },
            "/api/transfers/forget" => match body["name"].as_str() {
                Some(name) => {
                    log(req, &format!("forget the connection {name}"));
                    Reply::done(self.backend.forget_connection(name))
                }
                None => Reply::error(400, "give name"),
            },
            "/api/transfers/plan" => {
                match serde_json::from_value::<paritasd::plans::Plan>(body.clone()) {
                    Ok(p) => {
                        log(req, &format!("schedule the transfer {:?}", p.name));
                        Reply::done(self.backend.save_plan(p))
                    }
                    Err(e) => bad(e),
                }
            }
            "/api/transfers/plan/forget" | "/api/transfers/plan/run" => {
                let Some(name) = body["name"].as_str() else {
                    return Reply::error(400, "give name");
                };
                if path.ends_with("/run") {
                    log(req, &format!("start the scheduled transfer {name:?}"));
                    Reply::done(self.backend.run_plan(name))
                } else {
                    log(req, &format!("forget the scheduled transfer {name:?}"));
                    Reply::done(self.backend.forget_plan(name))
                }
            }
            "/api/transfers/key" => {
                log(req, "make an SSH key for transfers");
                Reply::done(self.backend.make_transfer_key())
            }
            "/api/transfers/identify" => match body["host"].as_str() {
                Some(host) => match self.backend.identify_host(host, port) {
                    Ok(k) => Reply::json(200, json!({ "host_keys": k })),
                    Err(why) => Reply::error(409, &why),
                },
                None => Reply::error(400, "give host"),
            },
            "/api/transfers/list" => {
                match serde_json::from_value::<Remote>(body["remote"].clone()) {
                    Ok(remote) => {
                        let password = body["password"].as_str().map(str::to_string);
                        let at = body["path"].as_str().unwrap_or("");
                        match self.backend.list_remote(remote, password, at) {
                            Ok(l) => Reply::json(200, json!({ "entries": l })),
                            Err(why) => Reply::error(409, &why),
                        }
                    }
                    Err(e) => bad(e),
                }
            }
            _ => match serde_json::from_value::<Transfer>(body.clone()) {
                Ok(t) => {
                    let (n, host) = (t.names.len(), &t.remote.host);
                    let here = format!("{}/{}", t.place, t.path);
                    log(
                        req,
                        &match t.direction {
                            Direction::Get => format!("copy {n} item(s) from {host} to {here}"),
                            Direction::Put => format!("copy {n} item(s) from {here} to {host}"),
                        },
                    );
                    Reply::done(self.backend.start_transfer(t))
                }
                Err(e) => bad(e),
            },
        }
    }

    /// Turns the Console off, or on again for who gives the password.
    fn switch_console(&self, req: &HttpRequest, body: &Value) -> Reply {
        let Some(off) = body["off"].as_bool() else {
            return Reply::error(400, "give off");
        };
        if !off {
            let password = body["password"].as_str().unwrap_or("");
            let from = req.remote.map(|r| r.ip());
            let session = req.cookie.and_then(session_cookie).unwrap_or("");
            match self.auth.knows_password(session, from, password) {
                Ok(Login::Ok { .. }) => {}
                Ok(Login::TooMany) => {
                    return Reply::error(429, "too many failed attempts; wait a minute");
                }
                Ok(_) => {
                    log(req, "wrong password, turning the Console on");
                    return Reply::error(403, "the password is wrong");
                }
                Err(why) => return Reply::error(500, &why),
            }
        }
        let done = self.backend.web_prefs().and_then(|mut prefs| {
            prefs.console_off = off;
            self.backend.set_web_prefs(prefs)
        });
        if done.is_ok() && off {
            self.consoles.close_shells();
        }
        let words = if off { "off" } else { "on" };
        log(req, &format!("turn the Console {words}"));
        Reply::done(done.map(|_| format!("the Console is {words}")))
    }

    /// Opens, types into, resizes or closes one of the login's consoles.
    fn console_post(&self, path: &str, req: &HttpRequest, body: &Value) -> Reply {
        let owner = req.cookie.and_then(session_cookie).unwrap_or("");
        let size = |key: &str| body[key].as_u64().and_then(|n| u16::try_from(n).ok());
        if path == "/api/console/switch" {
            return self.switch_console(req, body);
        }
        if path == "/api/console/open" {
            if self.backend.web_prefs().is_ok_and(|p| p.console_off) {
                return Reply::error(
                    403,
                    "the Console is turned off: turn it on under Settings \u{203a} System",
                );
            }
            let (Some(cols), Some(rows)) = (size("cols"), size("rows")) else {
                return Reply::error(400, "give cols and rows");
            };
            let container = body["container"].as_str().map(|name| {
                let root = body["root"].as_bool() == Some(true);
                (name.to_string(), root)
            });
            let opened = self
                .consoles
                .add(
                    owner,
                    consoles::Kind::Shell,
                    container.clone(),
                    || match &container {
                        Some((name, root)) => {
                            self.backend.open_container_console(name, *root, cols, rows)
                        }
                        None => self.backend.open_console(cols, rows),
                    },
                );
            return match opened {
                Ok(id) => {
                    match &container {
                        Some((name, _)) => log(req, &format!("open a console in {name}")),
                        None => log(req, "open a console"),
                    }
                    Reply::json(200, json!({ "id": id }))
                }
                Err(why) => Reply::error(409, &why),
            };
        }
        let Some(id) = body["id"].as_str() else {
            return Reply::error(400, "give id");
        };
        let done = match path {
            "/api/console/input" => match (body["data"].as_str(), body["hex"].as_str()) {
                (Some(data), _) => self.consoles.input(owner, id, data.as_bytes()),
                (None, Some(hex)) => match from_hex(hex) {
                    Some(data) => self.consoles.input(owner, id, &data),
                    None => return Reply::error(400, "hex: not hex digits"),
                },
                _ => return Reply::error(400, "give data or hex"),
            },
            "/api/console/resize" => match (size("cols"), size("rows")) {
                (Some(cols), Some(rows)) => self.consoles.resize(owner, id, cols, rows),
                _ => return Reply::error(400, "give cols and rows"),
            },
            _ => {
                log(req, "close a console");
                self.consoles.close(owner, id)
            }
        };
        Reply::done(done.map(|()| "done".into()))
    }

    /// The console a request asks the output of, and where from, once
    /// checked (see [`CONSOLE_OUTPUT_PATH`]).
    pub(crate) fn console_output(
        &self,
        req: &HttpRequest,
    ) -> Result<(std::sync::Arc<consoles::Console>, u64), Reply> {
        if self.local && !req.host.is_some_and(is_local_host) {
            return Err(Reply::error(
                403,
                "use http://localhost/ to reach this page",
            ));
        }
        if self.logged_in(req).is_none() {
            return Err(Reply::error(401, "log in first"));
        }
        let q = query(req.url);
        let id = param(&q, "id").ok_or_else(|| Reply::error(400, "give id"))?;
        let from = param(&q, "from").and_then(|f| f.parse().ok()).unwrap_or(0);
        let owner = req.cookie.and_then(session_cookie).unwrap_or("");
        self.consoles
            .get(owner, id)
            .map(|c| (c, from))
            .map_err(|why| Reply::error(404, &why))
    }

    /// Closes the consoles whose login has ended.
    pub(crate) fn reap_consoles(&self) {
        self.consoles.reap(|owner| {
            self.auth
                .session_seen(owner, false)
                .is_some_and(|s| s.role == Role::Administrator)
        });
    }

    /// The CSRF token of the session of `req`, if it may send it.
    fn logged_in(&self, req: &HttpRequest) -> Option<String> {
        let seen = self.seen(req)?;
        let path = req.url.split(['?', '#']).next().unwrap_or("");
        let change = !matches!(req.method, "GET" | "HEAD");
        may(seen.role, change, path).then_some(seen.csrf)
    }

    fn session_info(&self, req: &HttpRequest) -> Reply {
        let password_set = match self.auth.password_set() {
            Ok(set) => set,
            Err(why) => return Reply::error(500, &why),
        };
        let seen = self.seen(req);
        let csrf = seen.as_ref().map(|s| &s.csrf);
        let mut info = json!({
            "logged_in": csrf.is_some(),
            "csrf": &csrf,
            "password_set": password_set,
            // Whether the login asks for a name: not which ones there are.
            "names": self.auth.users().is_ok_and(|u| !u.is_empty()),
            "login_allowed": self.logins_allowed(),
            "tls": self.tls,
            "demo": self.demo,
        });
        if let (Some(seen), Some(session)) = (&seen, req.cookie.and_then(session_cookie)) {
            let of = self.session_of(seen, session);
            info["two_step"] = of["two_step"].clone();
            info["user"] = of["name"].clone();
            info["role"] = of["role"].clone();
            info["may"] = of["may"].clone();
        }
        Reply::json(200, info)
    }

    /// Checks what every POST needs: this page's origin and JSON. Returns
    /// the parsed body.
    fn check_post(&self, req: &HttpRequest) -> Result<Value, Reply> {
        if let Some(origin) = req.origin {
            let scheme = if self.tls { "https" } else { "http" };
            let expected = req.host.map(|h| format!("{scheme}://{h}"));
            if expected.as_deref() != Some(origin) {
                return Err(Reply::error(403, "request from another site refused"));
            }
        }
        let json = req
            .content_type
            .is_some_and(|t| t.split(';').next().unwrap_or("").trim() == "application/json");
        if !json {
            return Err(Reply::error(415, "send JSON"));
        }
        if req.body.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(req.body).map_err(|e| Reply::error(400, &format!("bad JSON: {e}")))
    }

    /// Whether `req`, an upload whose body is not read yet, comes from
    /// this page, logged in.
    pub(crate) fn upload_checks(&self, req: &HttpRequest) -> Result<Seen, Reply> {
        if let Some(origin) = req.origin {
            let scheme = if self.tls { "https" } else { "http" };
            let expected = req.host.map(|h| format!("{scheme}://{h}"));
            if expected.as_deref() != Some(origin) {
                return Err(Reply::error(403, "request from another site refused"));
            }
        }
        let path = req.url.split(['?', '#']).next().unwrap_or("");
        let Some(seen) = self.gate(req, path, &Value::Null)? else {
            return Err(Reply::error(401, "log in first"));
        };
        if !Self::csrf_right(req, &seen) {
            return Err(Reply::error(
                403,
                "missing or wrong CSRF token; reload the page",
            ));
        }
        Ok(seen)
    }

    /// Starts receiving a part of a file uploaded into a folder, `bytes`
    /// long, once checked (`req`'s URL gives `place`, `path`, `name`,
    /// `conflict`, the file's `size`, and for a part after the first, its
    /// `offset` and the upload's `id`): the file to fill, at the part's
    /// place, and what [`App::file_upload_end`] needs.
    pub(crate) fn file_upload_start(
        &self,
        req: &HttpRequest,
        bytes: u64,
    ) -> Result<(std::fs::File, Upload), Reply> {
        let seen = self.upload_checks(req)?;
        let who = user_of(Some(&seen));
        let q = query(req.url);
        let (Some(place), Some(name)) = (param(&q, "place"), param(&q, "name")) else {
            return Err(Reply::error(400, "give place and name"));
        };
        let path = param(&q, "path").unwrap_or("");
        let conflict = match param(&q, "conflict").unwrap_or("refuse") {
            "keep-both" => paritasd::files::Conflict::KeepBoth,
            "skip" => paritasd::files::Conflict::Skip,
            _ => paritasd::files::Conflict::Refuse,
        };
        let number = |key: &str| param(&q, key).and_then(|v| v.parse::<u64>().ok());
        let size = number("size").unwrap_or(bytes);
        let offset = number("offset").unwrap_or(0);
        if offset.checked_add(bytes).is_none_or(|end| end > size) {
            return Err(Reply::error(400, "the part goes past the file's size"));
        }
        let (file, temp) = match param(&q, "id") {
            Some(id) => {
                let (file, received) = self
                    .backend
                    .resume_upload(who, place, id)
                    .map_err(|e| Reply::error(404, &e))?;
                if received != offset {
                    return Err(Reply::json(
                        409,
                        json!({
                            "error": format!("{received} bytes have come, not {offset}"),
                            "id": id,
                            "received": received,
                        }),
                    ));
                }
                (file, id.to_string())
            }
            None if offset == 0 => self
                .backend
                .start_upload(who, place, path, name, size)
                .map_err(|e| Reply::error(409, &e))?,
            None => return Err(Reply::error(400, "give the upload's id")),
        };
        Ok((
            file,
            Upload {
                who: who.map(String::from),
                place: place.into(),
                path: path.into(),
                name: name.into(),
                temp,
                conflict,
                size,
                offset,
            },
        ))
    }

    /// Ends a part of an upload, `written` bytes of it received (all of it
    /// if `whole`): the file is named once all of it has come; an upload
    /// cut off is kept to resume.
    pub(crate) fn file_upload_end(
        &self,
        req: &HttpRequest,
        up: &Upload,
        whole: bool,
        written: u64,
    ) -> Reply {
        let received = up.offset + written;
        if !whole {
            return Reply::json(
                400,
                json!({
                    "error": "the upload was cut off; send the rest to resume it",
                    "id": up.temp,
                    "received": received,
                }),
            );
        }
        if received < up.size {
            return Reply::json(200, json!({ "id": up.temp, "received": received }));
        }
        match self.backend.finish_upload(
            up.who.as_deref(),
            &up.place,
            &up.temp,
            &up.name,
            up.conflict,
        ) {
            Ok(got) => {
                let by = self.seen(req).and_then(|s| s.who);
                let req = &HttpRequest {
                    who: by.as_deref(),
                    ..*req
                };
                log(req, &format!("upload {} to {}/{}", got, up.place, up.path));
                Reply::json(
                    200,
                    json!({ "done": format!("{got} uploaded"), "name": got, "received": received }),
                )
            }
            Err(why) => Reply::error(409, &why),
        }
    }

    /// Whether `req`, whose body is not read yet, may upload a release to
    /// install: where to write it if so.
    pub(crate) fn upload_allowed(&self, req: &HttpRequest) -> Result<PathBuf, Reply> {
        self.upload_checks(req)?;
        let Some(dir) = self.backend.upload_dir() else {
            return Err(Reply::error(
                400,
                "releases are installed on Paritas OS only",
            ));
        };
        match self.backend.update() {
            Ok(s) if s.job.as_ref().is_some_and(|j| j.running()) => {
                Err(Reply::error(409, "an update is already being made"))
            }
            Ok(s) if s.unsupported.is_some() => {
                Err(Reply::error(400, s.unsupported.as_deref().unwrap_or("")))
            }
            Ok(_) => Ok(dir.join("upload.zip")),
            Err(e) => Err(Reply::error(502, &e)),
        }
    }

    /// Restores the stick's settings from an uploaded backup, `data`, once
    /// [`App::upload_checks`] let it in.
    pub(crate) fn stick_uploaded(&self, req: &HttpRequest, data: &[u8]) -> Reply {
        let q = query(req.url);
        let named = param(&q, "parts").unwrap_or("");
        let parts = match parts_of(named.split(',').filter(|p| !p.is_empty()).collect()) {
            Ok(parts) => parts,
            Err(e) => return Reply::error(400, &e),
        };
        log(req, "restore the stick's settings from an uploaded backup");
        let Some(dir) = self.backend.upload_dir() else {
            return Reply::error(400, "settings are restored on the Paritas OS only");
        };
        // It has passwords in it, if only as they are kept: for root alone,
        // in memory, and not for long.
        let file = dir.join("settings.tar");
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| paritasd::record::save(&file, data))
            .map_err(|e| format!("the upload could not be kept: {e}"));
        let reply = match written {
            Ok(()) => Reply::done(self.backend.restore_stick(&file, parts)),
            Err(e) => Reply::error(500, &e),
        };
        let _ = std::fs::remove_file(paritasd::record::tmp_of(&file));
        let _ = std::fs::remove_file(&file);
        reply
    }

    /// Installs a release uploaded to `file` (see [`App::upload_allowed`]),
    /// even unsigned with `allow_unsigned` (`?unsigned=1`, a box ticked on
    /// the page).
    pub(crate) fn uploaded(&self, req: &HttpRequest, file: &Path, allow_unsigned: bool) -> Reply {
        log(
            req,
            if allow_unsigned {
                "install an uploaded release, allowing an unsigned one"
            } else {
                "install an uploaded release"
            },
        );
        Reply::done(
            self.backend
                .install_update(None, Some(file.to_path_buf()), allow_unsigned),
        )
    }

    fn post(&self, path: &str, req: &HttpRequest, body: &Value, seen: Option<&Seen>) -> Reply {
        // For whom files are changed, with their rights only.
        let who = user_of(seen);
        if path == "/api/login" {
            return self.login(req, body);
        }
        if path == "/api/setup" {
            return self.setup(req, body);
        }
        if !matches!(
            path,
            "/api/logout"
                | "/api/logout/all"
                | "/api/password"
                | "/api/two-step/new"
                | "/api/two-step/on"
                | "/api/two-step/off"
                | "/api/certificate"
                | "/api/certificate/remove"
                | "/api/acme"
                | "/api/acme/forget"
                | "/api/replace"
                | "/api/create"
                | "/api/add"
                | "/api/trust"
                | "/api/check"
                | "/api/stop"
                | "/api/start"
                | "/api/detach"
                | "/api/rescan"
                | "/api/diagnostics"
                | "/api/format"
                | "/api/share"
                | "/api/share/remove"
                | "/api/user/add"
                | "/api/user/password"
                | "/api/user/remove"
                | "/api/user/shares"
                | "/api/user/web"
                | "/api/files/folder"
                | "/api/files/rename"
                | "/api/files/op"
                | "/api/files/cancel"
                | "/api/files/undo"
                | "/api/files/fetch"
                | "/api/files/write"
                | "/api/files/upload/abort"
                | "/api/disk/mount"
                | "/api/disk/unmount"
                | "/api/system"
                | "/api/system/root-password"
                | "/api/system/network/confirm"
                | "/api/system/network/revert"
                | "/api/docker"
                | "/api/vms"
                | "/api/docker/project"
                | "/api/docker/project/remove"
                | "/api/docker/updates"
                | "/api/docker/registry"
                | "/api/docker/registry/remove"
                | "/api/docker/project/action"
                | "/api/docker/container/action"
                | "/api/docker/network"
                | "/api/docker/network/remove"
                | "/api/docker/volume"
                | "/api/docker/volume/remove"
                | "/api/docker/image/remove"
                | "/api/docker/images/prune"
                | "/api/self-tests"
                | "/api/console/open"
                | "/api/console/switch"
                | "/api/console/input"
                | "/api/console/resize"
                | "/api/console/close"
                | "/api/packages/install"
                | "/api/packages/remove"
                | "/api/tailscale"
                | "/api/wifi"
                | "/api/remotes"
                | "/api/remotes/act"
                | "/api/undelete"
                | "/api/arrays/act"
                | "/api/pools"
                | "/api/encryption"
                | "/api/allowlist"
                | "/api/spinup"
                | "/api/ups"
                | "/api/checksums"
                | "/api/change"
                | "/api/change/cancel"
                | "/api/grow"
                | "/api/disk/erase"
                | "/api/stick/copy"
                | "/api/sas/take"
                | "/api/sas/remove"
                | "/api/sas/update"
                | "/api/mirror/key"
                | "/api/mirror/enter"
                | "/api/mirror/accept"
                | "/api/mirror/forget"
                | "/api/mirror/copy"
                | "/api/mirror/copy/forget"
                | "/api/mirror/copy/run"
                | "/api/mirror/versions"
                | "/api/mirror/restore"
                | "/api/mirror/receiving"
                | "/api/mirror/invite"
                | "/api/mirror/removes"
                | "/api/mirror/settle"
                | "/api/mirror/end"
                | "/api/tailscale/login"
                | "/api/tailscale/logout"
                | "/api/transfers/save"
                | "/api/transfers/forget"
                | "/api/transfers/key"
                | "/api/transfers/identify"
                | "/api/transfers/list"
                | "/api/transfers/start"
                | "/api/transfers/plan"
                | "/api/transfers/plan/forget"
                | "/api/transfers/plan/run"
                | "/api/vms/save"
                | "/api/vms/remove"
                | "/api/vms/action"
                | "/api/vms/screen"
                | "/api/cache"
                | "/api/cache/mirror"
                | "/api/cache/remove"
                | "/api/cache/settings"
                | "/api/cache/mover"
                | "/api/empty"
                | "/api/take-out"
                | "/api/stick/backup"
                | "/api/stick/restore"
                | "/api/system/restart"
                | "/api/system/off"
                | "/api/update/install"
                | "/api/update/rollback"
                | "/api/spindown"
                | "/api/spindown/now"
                | "/api/shares/measure"
                | "/api/share/rename"
                | "/api/disk/fscheck"
                | "/api/share/bin/restore"
                | "/api/share/snapshots"
                | "/api/share/bin/empty"
                | "/api/share/doubles"
                | "/api/system/clock"
                | "/api/notifications/read"
                | "/api/notifications/clear"
                | "/api/notify"
                | "/api/notify/test"
                | "/api/prefs"
                | "/api/disk/self-test"
                | "/api/disk/acknowledge"
        ) {
            return Reply::error(404, "not found");
        }
        let Some(csrf) = self.logged_in(req) else {
            return Reply::error(401, "log in first");
        };
        if !req.csrf.is_some_and(|t| auth::same(t, &csrf)) {
            return Reply::error(403, "missing or wrong CSRF token; reload the page");
        }
        match path {
            "/api/logout" => {
                if let Some(s) = req.cookie.and_then(session_cookie) {
                    self.auth.logout(s);
                }
                self.reap_consoles();
                Reply::json(200, json!({ "done": "logged out" }))
                    .with_cookie(cookie("", 0, self.tls))
            }
            "/api/self-tests" => {
                let days = body["every_days"]
                    .as_u64()
                    .and_then(|d| u32::try_from(d).ok());
                let Some(days) = days else {
                    return Reply::error(400, "give every_days");
                };
                log(req, &format!("test the disks every {days} days"));
                Reply::done(self.backend.set_self_tests(days))
            }
            "/api/logout/all" => {
                let count = self.auth.logout_all();
                self.reap_consoles();
                log(req, &format!("logged everyone out ({count})"));
                Reply::json(200, json!({ "done": "everyone is logged out" }))
                    .with_cookie(cookie("", 0, self.tls))
            }
            "/api/password" => {
                let (Some(current), Some(new)) = (body["current"].as_str(), body["new"].as_str())
                else {
                    return Reply::error(400, "give current and new");
                };
                let session = req.cookie.and_then(session_cookie).unwrap_or("");
                let from = req.remote.map(|r| r.ip());
                match self.auth.change_password(session, from, current, new) {
                    Ok(Login::Ok { .. }) => {
                        self.reap_consoles();
                        log(req, "changed the web password; other logins ended");
                        Reply::json(
                            200,
                            json!({ "done": "the password is changed, and every other login ended" }),
                        )
                    }
                    // Not 401, which the page takes for the end of its login.
                    Ok(Login::Wrong) => {
                        log(req, "wrong password, changing it");
                        Reply::error(403, "the current password is wrong")
                    }
                    Ok(Login::TooMany) => {
                        Reply::error(429, "too many failed attempts; wait a minute")
                    }
                    Ok(_) => Reply::error(409, "no password is set"),
                    Err(why) => Reply::error(409, &why),
                }
            }
            // A secret for an authenticator app: kept only once a code made
            // with it comes back.
            "/api/two-step/new" => {
                let made = paritasd::totp::new_secret().and_then(|secret| {
                    let host = self
                        .backend
                        .system()
                        .map(|s| s.settings.hostname)
                        .unwrap_or_else(|_| "server".into());
                    let uri = paritasd::totp::uri(&secret, "Paritas", &host);
                    let qr = qr::encode(&uri).ok_or("no QR code can be made")?;
                    Ok(json!({ "secret": secret, "uri": uri, "qr": qr }))
                });
                match made {
                    Ok(v) => Reply::json(200, v),
                    Err(why) => Reply::error(500, &why),
                }
            }
            "/api/two-step/on" | "/api/two-step/off" => {
                let Some(password) = body["password"].as_str() else {
                    return Reply::error(400, "give the password");
                };
                let from = req.remote.map(|r| r.ip());
                let done = if path.ends_with("/on") {
                    let (Some(secret), Some(code)) =
                        (body["secret"].as_str(), body["code"].as_str())
                    else {
                        return Reply::error(400, "give secret and code");
                    };
                    let session = req.cookie.and_then(session_cookie).unwrap_or("");
                    match self.auth.two_step_on(session, from, password, secret, code) {
                        Ok(Ok(codes)) => {
                            self.reap_consoles();
                            log(req, "turned two-step login on; other logins ended");
                            return Reply::json(
                                200,
                                json!({ "done": "two-step login is on", "codes": codes }),
                            );
                        }
                        Ok(Err(why)) => Ok(why),
                        Err(e) => Err(e),
                    }
                } else {
                    let session = req.cookie.and_then(session_cookie).unwrap_or("");
                    self.auth.two_step_end(session, from, password)
                };
                match done {
                    Ok(Login::Ok { .. }) => {
                        log(req, "turned two-step login off");
                        Reply::json(200, json!({ "done": "two-step login is off" }))
                    }
                    Ok(Login::WrongCode) => Reply::error(
                        403,
                        "that code is not right: is the clock of the phone, and of this server, right?",
                    ),
                    Ok(Login::TooMany) => {
                        Reply::error(429, "too many failed attempts; wait a minute")
                    }
                    Ok(_) => {
                        log(req, "wrong password, changing two-step login");
                        Reply::error(403, "the password is wrong")
                    }
                    Err(why) => Reply::error(409, &why),
                }
            }
            "/api/acme" => {
                match serde_json::from_value::<paritasd::acme::AcmeSettings>(body.clone()) {
                    Ok(settings) => {
                        log(req, &format!("get a certificate for {:?}", settings.domain));
                        Reply::done(self.backend.set_acme(settings))
                    }
                    Err(e) => Reply::error(400, &e.to_string()),
                }
            }
            "/api/acme/forget" => {
                log(req, "do not renew the certificate any more");
                Reply::done(self.backend.forget_acme())
            }
            "/api/certificate" | "/api/certificate/remove" => {
                // Another one, or none: not one that comes back by itself.
                let _ = self.backend.forget_acme();
                let Some(certs) = &self.certs else {
                    return Reply::error(
                        409,
                        "the certificate was given when the web server was started, or it \
                         serves without HTTPS: it cannot be changed here",
                    );
                };
                if path.ends_with("remove") {
                    log(req, "remove the web page's own certificate");
                    return Reply::done(certs.remove());
                }
                let Some(pem) = body["pem"].as_str() else {
                    return Reply::error(400, "give pem: the certificate and its key");
                };
                log(req, "set the web page's own certificate");
                Reply::done(certs.set(pem))
            }
            "/api/replace" => {
                let (Some(member), Some(disk)) = (body["member"].as_str(), body["disk"].as_str())
                else {
                    return Reply::error(400, "give member and disk");
                };
                let erase = body["erase"].as_bool().unwrap_or(false);
                log(
                    req,
                    &format!(
                        "replace {member} with {disk}{}",
                        if erase { ", erasing it" } else { "" }
                    ),
                );
                Reply::done(self.backend.replace(member, Path::new(disk), erase))
            }
            "/api/create" => {
                let paths = |key: &str| -> Option<Vec<PathBuf>> {
                    body[key]
                        .as_array()?
                        .iter()
                        .map(|v| v.as_str().map(PathBuf::from))
                        .collect()
                };
                let (Some(parity), Some(data)) = (paths("parity"), paths("data")) else {
                    return Reply::error(400, "give parity and data as lists of disks");
                };
                let erase = body["erase"].as_bool().unwrap_or(false);
                let unprotected = body["unprotected"].as_bool().unwrap_or(false);
                let list = |v: &[PathBuf]| {
                    v.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                log(
                    req,
                    &format!(
                        "create an array: parity {}, data {}{}",
                        list(&parity),
                        list(&data),
                        if erase {
                            ", erasing disks not blank"
                        } else {
                            ""
                        }
                    ),
                );
                Reply::done(self.backend.create(parity, data, erase, unprotected))
            }
            "/api/add" => {
                let Some(disk) = body["disk"].as_str() else {
                    return Reply::error(400, "give disk");
                };
                let erase = body["erase"].as_bool().unwrap_or(false);
                let parity = body["parity"].as_bool().unwrap_or(false);
                let array = body["array"].as_str().map(str::to_owned);
                log(
                    req,
                    &format!(
                        "add {disk} to the array as a {} disk{}",
                        if parity { "parity" } else { "data" },
                        if erase { ", erasing it" } else { "" }
                    ),
                );
                Reply::done(self.backend.add_disk(Path::new(disk), erase, parity, array))
            }
            "/api/check" => {
                let Some(action) = body["action"].as_str() else {
                    return Reply::error(
                        400,
                        "give an action: start, pause, resume, cancel or schedule",
                    );
                };
                let policy = body["policy"].as_str().map(str::to_owned);
                let every_days = body["every_days"].as_u64().map(|d| d.min(3650) as u32);
                let hours = body["hours"].as_str().map(str::to_owned);
                if action == "schedule" && every_days.is_none() && hours.is_none() {
                    return Reply::error(
                        400,
                        "give every_days, a number of days (0: never), or hours",
                    );
                }
                let array = body["array"].as_str().map(str::to_owned);
                log(req, &format!("parity check: {action}"));
                Reply::done(
                    self.backend
                        .parity_check(action, policy, every_days, hours, array),
                )
            }
            "/api/trust" => {
                let Some(members) = body["members"].as_array().and_then(|v| {
                    v.iter()
                        .map(|m| m.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                }) else {
                    return Reply::error(400, "give members, a list of names");
                };
                log(
                    req,
                    &format!("accept {} as they are", members.join(" and ")),
                );
                Reply::done(self.backend.trust(members))
            }
            "/api/stop" => {
                log(req, "stop the array");
                Reply::done(self.backend.stop())
            }
            "/api/start" => {
                let force = body["force"].as_bool().unwrap_or(false);
                log(
                    req,
                    if force {
                        "start the array, forced"
                    } else {
                        "start the array"
                    },
                );
                Reply::done(self.backend.start(force))
            }
            "/api/detach" => {
                let Some(disk) = body["disk"].as_str() else {
                    return Reply::error(400, "give disk");
                };
                log(req, &format!("spin down and detach {disk}"));
                Reply::done(self.backend.detach(Path::new(disk)))
            }
            "/api/rescan" => Reply::done(self.backend.rescan()),
            // As the GET, without words that should not be in it either.
            "/api/diagnostics" => {
                let words: Vec<String> = body["hide"]
                    .as_array()
                    .map(|w| {
                        w.iter()
                            .filter_map(|w| w.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if words.len() > 50 {
                    return Reply::error(400, "at most 50 words");
                }
                log(req, "make the diagnostics report");
                let text = diagnostics::report(self.backend, &words);
                Reply::new(200, "text/plain; charset=utf-8", text)
            }
            "/api/format" => {
                let (Some(member), Some(fs)) =
                    (body["member"].as_str(), body["filesystem"].as_str())
                else {
                    return Reply::error(400, "give member and filesystem");
                };
                log(req, &format!("format {member} as {fs}"));
                let erase = body["erase"].as_bool().unwrap_or(false);
                let encrypt = body["encrypt"].as_bool();
                Reply::done(self.backend.format(member, fs, erase, encrypt))
            }
            "/api/share" => {
                let config: paritasd::shares::ShareConfig =
                    match serde_json::from_value(body.clone()) {
                        Ok(c) => c,
                        Err(e) => return Reply::error(400, &format!("bad share settings: {e}")),
                    };
                log(req, &format!("save share {:?}", config.name));
                Reply::done(self.backend.save_share(config))
            }
            "/api/share/rename" => {
                let (Some(name), Some(to)) = (body["name"].as_str(), body["to"].as_str()) else {
                    return Reply::error(400, "give name and to");
                };
                log(req, &format!("rename share {name:?} to {to:?}"));
                Reply::done(self.backend.rename_share(name, to))
            }
            "/api/disk/fscheck" => {
                let Some(member) = body["member"].as_str() else {
                    return Reply::error(400, "give member");
                };
                let repair = body["repair"].as_bool().unwrap_or(false);
                let drop_log = body["drop_log"].as_bool().unwrap_or(false);
                log(
                    req,
                    &format!(
                        "{} the filesystem on {member}{}",
                        if repair { "repair" } else { "check" },
                        if drop_log { ", without its log" } else { "" }
                    ),
                );
                Reply::done(self.backend.check_filesystem(member, repair, drop_log))
            }
            "/api/share/remove" => {
                let Some(name) = body["name"].as_str() else {
                    return Reply::error(400, "give name");
                };
                let delete_files = body["delete_files"].as_bool().unwrap_or(false);
                log(
                    req,
                    &format!(
                        "remove share {name:?}{}",
                        if delete_files { " with its files" } else { "" }
                    ),
                );
                Reply::done(self.backend.remove_share(name, delete_files))
            }
            "/api/user/add" | "/api/user/password" => {
                let (Some(name), Some(password)) =
                    (body["name"].as_str(), body["password"].as_str())
                else {
                    return Reply::error(400, "give name and password");
                };
                if path == "/api/user/add" {
                    log(req, &format!("add user {name:?}"));
                    Reply::done(self.backend.add_user(name, password))
                } else {
                    log(req, &format!("change the password of {name:?}"));
                    Reply::done(self.backend.set_password(name, password))
                }
            }
            "/api/user/remove" => {
                let Some(name) = body["name"].as_str() else {
                    return Reply::error(400, "give name");
                };
                log(req, &format!("remove user {name:?}"));
                // Their login first: another with the name must not get it.
                if !self.demo
                    && let Err(why) = self.auth.forget_user(name)
                {
                    return Reply::error(500, &why);
                }
                Reply::done(self.backend.remove_user(name))
            }
            "/api/user/web" => self.set_web_user(req, body),
            "/api/files/folder" | "/api/files/rename" => {
                let (Some(place), Some(name)) = (body["place"].as_str(), body["name"].as_str())
                else {
                    return Reply::error(400, "give place, path and name");
                };
                let at = body["path"].as_str().unwrap_or("");
                if path == "/api/files/folder" {
                    log(req, &format!("make folder {name:?} in {place}/{at}"));
                    Reply::done(self.backend.make_folder(who, place, at, name))
                } else {
                    log(req, &format!("rename {place}/{at} to {name:?}"));
                    Reply::done(self.backend.rename_file(who, place, at, name))
                }
            }
            "/api/files/op" => {
                let op: paritasd::files::FileOp = match serde_json::from_value(body["op"].clone()) {
                    Ok(op) => op,
                    Err(e) => return Reply::error(400, &format!("bad request: {e}")),
                };
                let to = match op.kind {
                    paritasd::files::OpKind::Delete => String::new(),
                    _ => format!(
                        " to {}/{}",
                        op.to_place.as_deref().unwrap_or(&op.place),
                        op.to_path
                    ),
                };
                log(
                    req,
                    &format!(
                        "{:?} {} item(s) in {}{to}",
                        op.kind,
                        op.items.len(),
                        op.place
                    ),
                );
                Reply::done(self.backend.file_op(who, op))
            }
            "/api/files/undo" => {
                let Some(id) = body["id"].as_u64() else {
                    return Reply::error(400, "give id");
                };
                log(req, &format!("undo file job {id}"));
                Reply::done(self.backend.undo_file_job(who, id))
            }
            "/api/files/fetch" => {
                let (Some(place), Some(url)) = (body["place"].as_str(), body["url"].as_str())
                else {
                    return Reply::error(400, "give place, path and url");
                };
                let at = body["path"].as_str().unwrap_or("");
                let conflict = match body["conflict"].as_str().unwrap_or("refuse") {
                    "keep-both" => paritasd::files::Conflict::KeepBoth,
                    "skip" => paritasd::files::Conflict::Skip,
                    _ => paritasd::files::Conflict::Refuse,
                };
                log(req, &format!("download {url} to {place}/{at}"));
                Reply::done(self.backend.fetch_url(place, at, url, conflict))
            }
            "/api/files/write" => {
                let (Some(place), Some(at), Some(disk)) = (
                    body["place"].as_str(),
                    body["path"].as_str(),
                    body["disk"].as_str(),
                ) else {
                    return Reply::error(400, "give place, path and disk");
                };
                let confirm = body["confirm"].as_str().unwrap_or("");
                log(req, &format!("write image {place}/{at} to {disk}"));
                Reply::done(
                    self.backend
                        .write_image(place, at, Path::new(disk), confirm),
                )
            }
            "/api/files/upload/abort" => {
                let (Some(place), Some(id)) = (body["place"].as_str(), body["id"].as_str()) else {
                    return Reply::error(400, "give place and id");
                };
                Reply::done(self.backend.abort_upload(who, place, id))
            }
            "/api/files/cancel" => {
                let Some(id) = body["id"].as_u64() else {
                    return Reply::error(400, "give id");
                };
                Reply::done(self.backend.cancel_file_job(id))
            }
            "/api/disk/mount" | "/api/disk/unmount" => {
                let Some(disk) = body["disk"].as_str() else {
                    return Reply::error(400, "give disk");
                };
                if path == "/api/disk/mount" {
                    log(req, &format!("mount {disk} to browse it"));
                    Reply::done(self.backend.mount_disk(Path::new(disk)))
                } else {
                    log(req, &format!("unmount {disk}"));
                    Reply::done(self.backend.unmount_disk(Path::new(disk)))
                }
            }
            "/api/user/shares" => {
                let share = match &body["share"] {
                    Value::Null => None,
                    Value::String(s) => Some(s.clone()),
                    _ => return Reply::error(400, "give share: a share's name, or null"),
                };
                log(req, &format!("give users a share of their own: {share:?}"));
                Reply::done(self.backend.set_user_shares(share))
            }
            "/api/system" => {
                let settings: paritasd::system::SystemSettings =
                    match serde_json::from_value(body.clone()) {
                        Ok(s) => s,
                        Err(e) => return Reply::error(400, &format!("bad settings: {e}")),
                    };
                log(req, "change the system's settings");
                Reply::done(self.backend.set_system(settings))
            }
            "/api/stick/backup" => {
                log(req, "back up the stick's settings");
                Reply::done(self.backend.backup_stick())
            }
            "/api/stick/restore" => {
                let Some(path) = body["path"].as_str() else {
                    return Reply::error(400, "give path");
                };
                // Only a backup the server lists: not any file of the system.
                let listed = match self.backend.stick() {
                    Ok(s) => s
                        .backups
                        .iter()
                        .flat_map(|b| std::iter::once(&b.path).chain(&b.copies))
                        .any(|p| p.as_os_str() == path),
                    Err(e) => return Reply::error(500, &e),
                };
                if !listed {
                    return Reply::error(400, "not a backup of the stick on the array");
                }
                let names = body["parts"]
                    .as_array()
                    .map_or(vec![], |a| a.iter().filter_map(|p| p.as_str()).collect());
                let parts = match parts_of(names) {
                    Ok(parts) => parts,
                    Err(e) => return Reply::error(400, &e),
                };
                log(req, &format!("restore the stick's settings from {path}"));
                Reply::done(
                    self.backend
                        .restore_stick(std::path::Path::new(path), parts),
                )
            }
            "/api/system/restart" => {
                log(req, "restart the system");
                Reply::done(self.backend.restart())
            }
            "/api/system/off" => {
                log(req, "turn the system off");
                Reply::done(self.backend.turn_off())
            }
            "/api/update/install" => {
                let Some(version) = body["version"].as_str() else {
                    return Reply::error(400, "give version");
                };
                log(req, &format!("install Paritas {version}"));
                Reply::done(
                    self.backend
                        .install_update(Some(version.into()), None, false),
                )
            }
            "/api/update/rollback" => {
                log(req, "make the previous version the one that starts");
                Reply::done(self.backend.roll_back_update())
            }
            "/api/spindown" => {
                let disks: Vec<String> = body["disks"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|d| d.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let minutes = match &body["minutes"] {
                    serde_json::Value::Null => None,
                    v => match v.as_u64().and_then(|m| u32::try_from(m).ok()) {
                        Some(m) => Some(m),
                        None => return Reply::error(400, "minutes: a whole number, or null"),
                    },
                };
                log(req, "set when disks spin down");
                Reply::done(self.backend.set_spin_down(disks, minutes))
            }
            "/api/share/doubles" => {
                let action = match body["action"].as_str() {
                    Some(a @ ("find" | "clean")) => a,
                    _ => return Reply::error(400, "give action: find or clean"),
                };
                if action == "clean" {
                    log(req, "remove the second ones of files on two disks");
                }
                match self.backend.doubles(action) {
                    Ok(_) => Reply::done(Ok("looking for files on two disks".into())),
                    Err(why) => Reply::error(409, &why),
                }
            }
            "/api/share/bin/restore" | "/api/share/bin/empty" => {
                let Some(share) = body["share"].as_str() else {
                    return Reply::error(400, "give share");
                };
                if path.ends_with("/empty") {
                    log(req, &format!("empty the recycle bin of share {share}"));
                    return Reply::done(self.backend.empty_recycle_bin(share));
                }
                let items: Vec<String> = body["items"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|d| d.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if items.is_empty() {
                    return Reply::error(400, "give items");
                }
                log(
                    req,
                    &format!("put {} item(s) back in share {share}", items.len()),
                );
                Reply::done(self.backend.put_back_recycled(share, items))
            }
            "/api/shares/measure" => {
                let shares: Vec<String> = body["shares"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|d| d.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                log(req, "count what shares hold");
                Reply::done(self.backend.measure_shares(shares))
            }
            "/api/spindown/now" => {
                let disks: Vec<String> = body["disks"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|d| d.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                log(req, "spin disks down");
                Reply::done(self.backend.spin_down_now(disks))
            }
            "/api/system/root-password" => {
                let Some(password) = body["password"].as_str() else {
                    return Reply::error(400, "give password");
                };
                log(req, "set root's password");
                Reply::done(self.backend.set_root_password(password))
            }
            "/api/system/network/confirm" => {
                log(req, "confirm the network change");
                Reply::done(self.backend.confirm_network())
            }
            "/api/system/network/revert" => {
                log(req, "undo the network change");
                Reply::done(self.backend.revert_network())
            }
            "/api/docker" => {
                let enabled = body["enabled"].as_bool();
                let location = body["location"].as_str().map(str::to_string);
                if enabled.is_none() && location.is_none() && body["look_for_updates"].is_null() {
                    return Reply::error(400, "give enabled, location or look_for_updates");
                }
                log(
                    req,
                    &format!("change Docker: on {enabled:?}, data on {location:?}"),
                );
                let look = body["look_for_updates"].as_bool();
                Reply::done(self.backend.set_docker(enabled, location, look))
            }
            "/api/cache" => {
                let Some(disk) = body["disk"].as_str() else {
                    return Reply::error(400, "give disk");
                };
                let filesystem = body["filesystem"].as_str().map(str::to_string);
                let erase = body["erase"].as_bool().unwrap_or(false);
                let mirror = body["mirror"].as_str();
                log(
                    req,
                    &format!(
                        "make the cache on {disk}{}{}",
                        mirror.map_or_else(String::new, |m| format!(", mirrored on {m}")),
                        if erase { ", erasing what is there" } else { "" }
                    ),
                );
                Reply::done(self.backend.set_cache(
                    Path::new(disk),
                    filesystem,
                    erase,
                    mirror.map(Path::new),
                    body["encrypt"].as_bool(),
                ))
            }
            "/api/cache/mirror" => {
                let Some(disk) = body["disk"].as_str() else {
                    return Reply::error(400, "give disk");
                };
                let erase = body["erase"].as_bool().unwrap_or(false);
                let instead = body["instead"].as_str();
                log(req, &format!("mirror the cache on {disk}"));
                Reply::done(self.backend.mirror_cache(
                    Path::new(disk),
                    instead.map(Path::new),
                    erase,
                ))
            }
            "/api/cache/remove" => {
                let force = body["force"].as_bool().unwrap_or(false);
                log(
                    req,
                    if force {
                        "remove the cache, with shares' files on it"
                    } else {
                        "remove the cache"
                    },
                );
                Reply::done(self.backend.remove_cache(force))
            }
            "/api/cache/settings" => {
                let min_free = body["min_free"].as_u64();
                let mover_at = body["mover_at"].as_str().map(str::to_string);
                if min_free.is_none() && mover_at.is_none() {
                    return Reply::error(400, "give min_free or mover_at");
                }
                log(
                    req,
                    &format!("change the cache: keep {min_free:?} free, mover at {mover_at:?}"),
                );
                Reply::done(self.backend.set_cache_settings(min_free, mover_at))
            }
            "/api/empty" => {
                let Some(action) = body["action"].as_str() else {
                    return Reply::error(400, "give action");
                };
                let text = |key: &str| body[key].as_str().map(str::to_string);
                let to: Vec<String> = body["to"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect();
                let disk = text("disk");
                let share = text("share");
                let what = disk.as_deref().or(share.as_deref()).unwrap_or("a disk");
                log(req, &format!("{action} emptying {what}"));
                let order = text("order");
                Reply::done(self.backend.empty_disk(action, disk, to, order, share))
            }
            "/api/take-out" => {
                let Some(disk) = body["disk"].as_str() else {
                    return Reply::error(400, "give disk");
                };
                log(req, &format!("take {disk} out of the array"));
                Reply::done(self.backend.take_out(disk))
            }
            "/api/cache/mover" => {
                let Some(action) = body["action"].as_str() else {
                    return Reply::error(400, "give action");
                };
                log(req, &format!("{action} the mover"));
                Reply::done(self.backend.mover(action))
            }
            "/api/docker/project" => {
                let (Some(name), Some(compose)) = (body["name"].as_str(), body["compose"].as_str())
                else {
                    return Reply::error(400, "give name and compose");
                };
                log(req, &format!("save the Compose project {name}"));
                Reply::done(self.backend.save_project(
                    name,
                    compose,
                    body["env"].as_str(),
                    body["autostart"].as_bool(),
                ))
            }
            "/api/docker/registry" => {
                match serde_json::from_value::<paritasd::docker_registries::NewRegistry>(
                    body.clone(),
                ) {
                    Ok(registry) => {
                        log(req, &format!("set the registry {}", registry.address));
                        Reply::done(self.backend.set_registry(registry))
                    }
                    Err(e) => Reply::error(400, &format!("a registry: {e}")),
                }
            }
            "/api/docker/registry/remove" => {
                let Some(address) = body["address"].as_str() else {
                    return Reply::error(400, "give address");
                };
                log(req, &format!("remove the registry {address}"));
                Reply::done(self.backend.remove_registry(address))
            }
            "/api/docker/updates" => {
                log(req, "look for newer images");
                Reply::done(self.backend.look_for_images())
            }
            "/api/docker/project/remove" => {
                let Some(name) = body["name"].as_str() else {
                    return Reply::error(400, "give name");
                };
                log(req, &format!("remove the Compose project {name}"));
                Reply::done(self.backend.remove_project(name))
            }
            "/api/docker/project/action" => {
                let (Some(name), Some(action)) = (body["name"].as_str(), body["action"].as_str())
                else {
                    return Reply::error(400, "give name and action");
                };
                log(req, &format!("{action} the Compose project {name}"));
                Reply::done(self.backend.project_action(name, action))
            }
            "/api/console/open"
            | "/api/console/switch"
            | "/api/console/input"
            | "/api/console/resize"
            | "/api/console/close" => self.console_post(path, req, body),
            "/api/change/cancel" => {
                log(req, "cancel the change of a disk");
                let array = body["array"].as_str().map(str::to_owned);
                Reply::done(self.backend.cancel_change(array))
            }
            "/api/change" => {
                let (Some(member), Some(disk)) = (body["member"].as_str(), body["disk"].as_str())
                else {
                    return Reply::error(400, "give member and disk");
                };
                let erase = body["erase"].as_bool().unwrap_or(false);
                log(req, &format!("change {member} for {disk}"));
                Reply::done(self.backend.change_disk(member, Path::new(disk), erase))
            }
            "/api/share/snapshots" => {
                let Some(share) = body["share"].as_str() else {
                    return Reply::error(400, "give share");
                };
                let action = body["action"].as_str().unwrap_or_default();
                let label = body["label"].as_str().map(str::to_string);
                log(req, &format!("snapshots of share {share}: {action}"));
                Reply::done(
                    self.backend
                        .snapshots_act(share, action, label, body["time"].as_u64()),
                )
            }
            "/api/disk/erase" => {
                let (Some(disk), Some(confirm)) = (body["disk"].as_str(), body["confirm"].as_str())
                else {
                    return Reply::error(400, "give disk and confirm");
                };
                let serial = body["serial"].as_str();
                log(req, &format!("erase {disk}"));
                Reply::done(self.backend.erase(disk, confirm, serial))
            }
            "/api/stick/copy" => {
                let (Some(disk), Some(confirm)) = (body["disk"].as_str(), body["confirm"].as_str())
                else {
                    return Reply::error(400, "give disk and confirm");
                };
                let serial = body["serial"].as_str();
                log(req, &format!("copy the boot drive to {disk}"));
                Reply::done(self.backend.copy_stick(Path::new(disk), confirm, serial))
            }
            "/api/grow" => {
                let Some(member) = body["member"].as_str() else {
                    return Reply::error(400, "give member");
                };
                let cancel = body["cancel"].as_bool().unwrap_or(false);
                let what = if cancel { "do not grow" } else { "grow" };
                log(req, &format!("{what} {member}"));
                Reply::done(self.backend.grow(member, cancel))
            }
            "/api/checksums" => {
                let action = body["action"].as_str().unwrap_or_default();
                let days = body["every_days"]
                    .as_u64()
                    .and_then(|d| u32::try_from(d).ok());
                let path = body["path"].as_str().map(str::to_string);
                log(req, &format!("checksums: {action}"));
                Reply::done(self.backend.checksums_act(action, days, path))
            }
            "/api/sas/take" | "/api/sas/remove" | "/api/sas/update" => {
                let text = |k: &str| body[k].as_str().unwrap_or_default().to_string();
                match path {
                    "/api/sas/take" => Reply::done(self.backend.take_sas_files(&text("folder"))),
                    "/api/sas/remove" => Reply::done(self.backend.remove_sas_file(&text("name"))),
                    _ => {
                        let (slot, firmware) = (text("slot"), text("firmware"));
                        log(req, &format!("update the SAS card {slot} with {firmware}"));
                        let bios = Some(text("bios")).filter(|b| !b.is_empty());
                        Reply::done(self.backend.update_sas_card(&slot, &firmware, bios))
                    }
                }
            }
            "/api/ups" => {
                match serde_json::from_value::<paritasd::ups::UpsSettings>(body.clone()) {
                    Ok(s) => {
                        let on = if s.enabled { "on" } else { "off" };
                        log(req, &format!("change the UPS: {on}"));
                        Reply::done(self.backend.set_ups(s))
                    }
                    Err(e) => Reply::error(400, &format!("settings: {e}")),
                }
            }
            "/api/spinup" => {
                match serde_json::from_value::<paritasd::spinup::SpinUpSettings>(body.clone()) {
                    Ok(s) => {
                        log(req, "change how disks spin up");
                        Reply::done(self.backend.set_spin_up(s))
                    }
                    Err(e) => Reply::error(400, &format!("settings: {e}")),
                }
            }
            "/api/allowlist" => {
                use paritasd::allowlist::{AllowlistSettings, Service};
                let mut settings = match serde_json::from_value::<AllowlistSettings>(body.clone()) {
                    Ok(s) => s,
                    Err(e) => return Reply::error(400, &format!("settings: {e}")),
                };
                if let Err(e) = settings.check() {
                    return Reply::error(400, &e);
                }
                // Not so that whoever asks for it is shut out by it.
                let here = self.backend.allowlist().map(|a| a.here).unwrap_or_default();
                if let Some(from) = req.remote.map(|r| r.ip().to_canonical())
                    && !settings.lets_in(Service::Web, from, &here)
                {
                    return Reply::error(
                        409,
                        &format!(
                            "you are at {from}, which this would shut out: add it to the networks, \
                             or leave the web page open to everyone"
                        ),
                    );
                }
                let on = if settings.enabled { "on" } else { "off" };
                log(
                    req,
                    &format!("change who may reach the server: allowlists {on}"),
                );
                Reply::done(self.backend.set_allowlist(settings))
            }
            "/api/remotes" => {
                let share = serde_json::from_value(body["share"].clone());
                let share: paritasd::remotes::RemoteShare = match share {
                    Ok(share) => share,
                    Err(e) => return Reply::error(400, &format!("share: {e}")),
                };
                let was = body["was"].as_str().map(str::to_owned);
                log(req, &format!("mount the remote share {}", share.name));
                Reply::done(self.backend.save_remote(share, was))
            }
            "/api/pools" => {
                let Some(pool) = body["pool"].as_str() else {
                    return Reply::error(400, "give the pool's name");
                };
                let act: paritasd::pools::PoolAct =
                    match serde_json::from_value(body["act"].clone()) {
                        Ok(act) => act,
                        Err(e) => return Reply::error(400, &format!("act: {e}")),
                    };
                log(req, &format!("pool {pool}: {act:?}"));
                Reply::done(self.backend.act_on_pool(pool, act))
            }
            "/api/encryption" => {
                let act: paritasd::crypt::Act = match serde_json::from_value(body["act"].clone()) {
                    Ok(act) => act,
                    // Not what it was, which may be a passphrase.
                    Err(_) => return Reply::error(400, "act: not known"),
                };
                // What is secret in it is not printed.
                log(req, &format!("encryption: {act:?}"));
                match self.backend.act_on_encryption(act) {
                    Ok(crate::EncryptionDone::Said(said)) => Reply::done(Ok(said)),
                    Ok(crate::EncryptionDone::RecoveryKey(key)) => {
                        Reply::json(200, json!({ "recovery_key": key }))
                    }
                    Err(why) => Reply::done(Err(why)),
                }
            }
            "/api/arrays/act" => {
                let (Some(array), Some(action)) = (body["array"].as_str(), body["action"].as_str())
                else {
                    return Reply::error(400, "give array and action");
                };
                let name = body["name"].as_str().map(str::to_owned);
                log(req, &format!("array {array}: {action}"));
                Reply::done(self.backend.act_on_array(action, array, name))
            }
            "/api/undelete" => {
                let Ok(act) = serde_json::from_value(body["act"].clone()) else {
                    return Reply::error(400, "act is find, restore, stop or forget");
                };
                let what = match &act {
                    paritasd::undelete::Act::Find { disk, .. } => {
                        format!("look for deleted files on {disk}")
                    }
                    paritasd::undelete::Act::Restore { share, .. } => {
                        format!("bring deleted files back to {share}")
                    }
                    paritasd::undelete::Act::Stop => "stop looking for deleted files".into(),
                    paritasd::undelete::Act::Forget => "forget the deleted files found".into(),
                };
                log(req, &what);
                Reply::done(self.backend.undelete_act(act))
            }
            "/api/remotes/act" => {
                let action = serde_json::from_value(body["action"].clone());
                let (Some(name), Ok(action)) = (body["name"].as_str(), action) else {
                    return Reply::error(400, "give name and action");
                };
                log(req, &format!("remote share {name}: {action:?}"));
                Reply::done(self.backend.act_on_remote(name, action))
            }
            "/api/wifi" => {
                use paritasd::wifi::WifiAct;
                match serde_json::from_value::<WifiAct>(body["act"].clone()) {
                    Ok(WifiAct::Scan) => match self.backend.wifi_scan() {
                        Ok(found) => Reply::json(200, json!({ "networks": found })),
                        Err(e) => Reply::done(Err(e)),
                    },
                    Ok(act) => {
                        // Its password is not printed.
                        log(req, &format!("wifi: {act:?}"));
                        Reply::done(self.backend.act_on_wifi(act))
                    }
                    // Not what it was, which may be a password.
                    Err(_) => Reply::error(400, "act: not known"),
                }
            }
            "/api/tailscale" => {
                match serde_json::from_value::<paritasd::tailscale::TailscaleSettings>(body.clone())
                {
                    Ok(s) => {
                        let on = if s.enabled { "on" } else { "off" };
                        log(req, &format!("change Tailscale: {on}"));
                        Reply::done(self.backend.set_tailscale(s))
                    }
                    Err(e) => Reply::error(400, &format!("settings: {e}")),
                }
            }
            "/api/transfers/save"
            | "/api/transfers/forget"
            | "/api/transfers/key"
            | "/api/transfers/identify"
            | "/api/transfers/list"
            | "/api/transfers/start"
            | "/api/transfers/plan"
            | "/api/transfers/plan/forget"
            | "/api/transfers/plan/run" => self.transfers_post(path, req, body),
            "/api/mirror/key"
            | "/api/mirror/enter"
            | "/api/mirror/accept"
            | "/api/mirror/forget"
            | "/api/mirror/copy"
            | "/api/mirror/copy/forget"
            | "/api/mirror/copy/run"
            | "/api/mirror/versions"
            | "/api/mirror/restore"
            | "/api/mirror/receiving"
            | "/api/mirror/invite"
            | "/api/mirror/removes"
            | "/api/mirror/settle"
            | "/api/mirror/end" => self.mirror_post(path, req, body),
            "/api/tailscale/login" | "/api/tailscale/logout" => {
                let login = path.ends_with("login");
                let key = body["key"].as_str().map(str::to_string);
                let what = if login { "log in to" } else { "log out of" };
                log(req, &format!("{what} Tailscale"));
                Reply::done(self.backend.tailscale_login(login, key))
            }
            "/api/packages/install" | "/api/packages/remove" => {
                let Some(name) = body["name"].as_str() else {
                    return Reply::error(400, "give name");
                };
                let install = path.ends_with("install");
                let what = if install { "install" } else { "remove" };
                log(req, &format!("{what} the package {name}"));
                Reply::done(self.backend.set_package(name, install))
            }
            "/api/vms" | "/api/vms/save" | "/api/vms/remove" | "/api/vms/action"
            | "/api/vms/screen" => self.vms_post(path, req, body),
            "/api/docker/container/action" => {
                let (Some(name), Some(action)) = (body["name"].as_str(), body["action"].as_str())
                else {
                    return Reply::error(400, "give name and action");
                };
                log(req, &format!("{action} the container {name}"));
                Reply::done(self.backend.container_action(name, action))
            }
            "/api/docker/network" => {
                let network: paritasd::docker_objects::NewNetwork =
                    match serde_json::from_value(body.clone()) {
                        Ok(n) => n,
                        Err(_) => return Reply::error(400, "give name, and driver, subnet…"),
                    };
                log(req, &format!("make the Docker network {}", network.name));
                Reply::done(self.backend.create_network(&network))
            }
            "/api/docker/image/remove" => {
                let Some(id) = body["id"].as_str() else {
                    return Reply::error(400, "give id");
                };
                log(req, &format!("remove the Docker image {id}"));
                Reply::done(self.backend.remove_image(id))
            }
            "/api/docker/images/prune" => {
                let all = body["all"].as_bool() == Some(true);
                log(
                    req,
                    if all {
                        "remove every unused Docker image"
                    } else {
                        "remove the Docker images updates left"
                    },
                );
                Reply::done(self.backend.prune_images(all))
            }
            "/api/docker/network/remove" | "/api/docker/volume" | "/api/docker/volume/remove" => {
                let Some(name) = body["name"].as_str() else {
                    return Reply::error(400, "give name");
                };
                match path {
                    "/api/docker/network/remove" => {
                        log(req, &format!("remove the Docker network {name}"));
                        Reply::done(self.backend.remove_network(name))
                    }
                    "/api/docker/volume" => {
                        log(req, &format!("make the Docker volume {name}"));
                        Reply::done(self.backend.create_volume(name))
                    }
                    _ => {
                        log(req, &format!("remove the Docker volume {name}"));
                        Reply::done(self.backend.remove_volume(name))
                    }
                }
            }
            "/api/system/clock" => {
                let Some(time) = body["time"].as_u64() else {
                    return Reply::error(400, "give time, in seconds since 1970");
                };
                log(req, &format!("set the clock to {time}"));
                Reply::done(self.backend.set_clock(time))
            }
            "/api/notifications/read" => {
                let ids = match &body["ids"] {
                    Value::Null => None,
                    v => match serde_json::from_value::<Vec<u64>>(v.clone()) {
                        Ok(ids) => Some(ids),
                        Err(_) => return Reply::error(400, "ids must be a list of numbers"),
                    },
                };
                Reply::done(self.backend.read_notifications(ids))
            }
            "/api/notifications/clear" => {
                log(req, "clear the notifications");
                Reply::done(self.backend.clear_notifications())
            }
            "/api/notify" => {
                let settings: paritasd::notify::Settings =
                    match serde_json::from_value(body.clone()) {
                        Ok(s) => s,
                        Err(e) => return Reply::error(400, &format!("bad settings: {e}")),
                    };
                log(req, "change the notification settings");
                Reply::done(self.backend.set_notify_settings(settings))
            }
            "/api/prefs" => {
                let prefs: paritasd::prefs::WebPrefs = match serde_json::from_value(body.clone()) {
                    Ok(p) => p,
                    Err(e) => return Reply::error(400, &format!("bad preferences: {e}")),
                };
                let before = self.backend.web_prefs().ok();
                let mut prefs = prefs;
                // Switched by a way of its own, which asks for the password.
                prefs.console_off = before.as_ref().is_some_and(|p| p.console_off);
                let before = before.map(|p| p.logout_after_minutes);
                match self.backend.set_web_prefs(prefs) {
                    Ok(p) => {
                        self.auth.set_logout_after(p.logout_after_minutes);
                        if before != Some(p.logout_after_minutes) {
                            log(
                                req,
                                &format!(
                                    "log out after {} minutes idle (0: never)",
                                    p.logout_after_minutes
                                ),
                            );
                        }
                        Reply::json(200, json!({ "prefs": p }))
                    }
                    Err(why) => Reply::error(400, &why),
                }
            }
            "/api/notify/test" => {
                let settings = match &body["settings"] {
                    Value::Null => None,
                    v => match serde_json::from_value(v.clone()) {
                        Ok(s) => Some(s),
                        Err(e) => return Reply::error(400, &format!("bad settings: {e}")),
                    },
                };
                log(req, "send a test notification");
                Reply::done(self.backend.test_notify(settings))
            }
            "/api/disk/acknowledge" => {
                let Some(member) = body["member"].as_str() else {
                    return Reply::error(400, "give member");
                };
                let undo = body["undo"].as_bool().unwrap_or(false);
                log(
                    req,
                    &format!(
                        "{} health counts of {member:?}",
                        if undo { "unacknowledge" } else { "acknowledge" }
                    ),
                );
                Reply::done(self.backend.acknowledge_health(member, undo))
            }
            "/api/disk/self-test" => {
                let Some(member) = body["member"].as_str() else {
                    return Reply::error(400, "give member");
                };
                let test: paritasd::health::SelfTest =
                    match serde_json::from_value(body["test"].clone()) {
                        Ok(t) => t,
                        Err(_) => return Reply::error(400, "test must be short, long or abort"),
                    };
                log(req, &format!("{} self-test on {member:?}", test.name()));
                Reply::done(self.backend.self_test(member, test))
            }
            _ => unreachable!("checked above"),
        }
    }

    /// Sets the first password, while none is set, for whoever has the setup
    /// code from the server's screen (over HTTPS, or on this machine).
    fn setup(&self, req: &HttpRequest, body: &Value) -> Reply {
        if !self.logins_allowed() {
            return Reply::error(
                403,
                "setting the password from the network needs HTTPS: start paritas web with --tls on",
            );
        }
        let (Some(password), Some(code)) = (body["password"].as_str(), body["code"].as_str())
        else {
            return Reply::error(
                400,
                "give the password, and the code on the server's screen",
            );
        };
        let from = req.remote.map(|r| r.ip());
        match self.auth.set_first_password(from, code, password) {
            Ok(Some(Login::Ok { session, csrf })) => {
                log(req, "set the first web password, and logged in");
                Reply::json(
                    200,
                    json!({ "logged_in": true, "csrf": csrf, "done": "password set" }),
                )
                .with_cookie(cookie(&session, 12 * 60 * 60, self.tls))
            }
            Ok(Some(Login::Wrong)) => {
                log(req, "wrong setup code");
                Reply::error(403, "that is not the code on the server's screen")
            }
            Ok(Some(Login::TooMany)) => {
                log(req, "setup refused: too many failures");
                Reply::error(429, "too many failed attempts; wait a minute")
            }
            Ok(Some(_)) => Reply::error(500, "the password was set, but logging in failed"),
            Ok(None) => Reply::error(409, "a password is already set: log in with it"),
            Err(why) if why.starts_with("the password") => Reply::error(400, &why),
            Err(why) => Reply::error(500, &why),
        }
    }

    fn login(&self, req: &HttpRequest, body: &Value) -> Reply {
        if !self.logins_allowed() {
            return Reply::error(
                403,
                "logging in from the network needs HTTPS: start paritas web with --tls on",
            );
        }
        let Some(password) = body["password"].as_str() else {
            return Reply::error(400, "give the password");
        };
        let from = req.remote.map(|r| r.ip());
        let code = body["code"].as_str();
        // Without a name: the administrator, with the web password.
        let name = body["name"]
            .as_str()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        match self.auth.login_as(from, name, password, code) {
            Ok(Login::Ok { session, csrf }) => {
                log(&HttpRequest { who: name, ..*req }, "logged in");
                Reply::json(200, json!({ "logged_in": true, "csrf": csrf })).with_cookie(cookie(
                    &session,
                    12 * 60 * 60,
                    self.tls,
                ))
            }
            Ok(Login::Wrong) => {
                log(req, "failed login");
                Reply::error(
                    401,
                    if name.is_some() {
                        "wrong name or password"
                    } else {
                        "wrong password"
                    },
                )
            }
            Ok(Login::CodeNeeded) => Reply::json(
                401,
                json!({ "error": "a code is needed too", "code_needed": true }),
            ),
            Ok(Login::WrongCode) => {
                log(
                    req,
                    "failed login: the password was right, the code was not",
                );
                Reply::json(
                    401,
                    json!({
                        "error": "that code is not right, or was used already",
                        "code_needed": true,
                    }),
                )
            }
            Ok(Login::TooMany) => {
                log(req, "login refused: too many failures");
                Reply::error(429, "too many failed attempts; wait a minute")
            }
            Ok(Login::NoPassword) => Reply::error(
                403,
                "no password is set yet: choose one on this page, or with `paritas web-password`",
            ),
            Err(why) => Reply::error(500, &why),
        }
    }
}

#[cfg(test)]
mod tests;
