# NGINX and passkeys

How to put the app behind NGINX on HTTPS so that people can sign in with passkeys. It is written
for an AI assistant working on the server, and works just as well for a person. The main steps
are for **NixOS**; [other systems](#not-on-nixos) are at the end.

Work through the steps in order. Each ends with a check: don't go on until it passes, and look in
[When something is wrong](#when-something-is-wrong) if it doesn't.

## How it fits together

```
browser --https, port 443--> NGINX --http, 127.0.0.1:3000--> media-calendar-manager
```

- NGINX holds the certificate. The app speaks plain HTTP, only to NGINX.
- `PUBLIC_URL` turns passkeys on. It must be exactly what is in the browser's address bar: scheme,
  name and port. The browser and the app both refuse a passkey at any other address.
- The app believes `X-Forwarded-For` and `X-Forwarded-Proto` from a proxy on the same machine.

## Rules for an AI assistant

1. **Ask first.** Get the answers in the next section from the owner. Don't guess the host name:
   passkeys stop working if it changes later.
2. **Read before you change.** Look at the server's present configuration, and add to it. Other
   sites may use the same NGINX, Postgres and firewall.
3. **On NixOS, change only the configuration** (`/etc/nixos`, or the flake the owner uses). Never
   edit `/etc/nginx` or a unit file: the next rebuild undoes it.
4. **Keep secrets out of sight.** Never print, log or paste into the chat the two-factor key, a
   certificate's private key, a DNS token or a password. Never write one in a `.nix` file: every
   user of the machine can read what ends up in `/nix/store`.
5. **Never make the two-factor key again** if `/var/lib/secrets/two-factor.key` exists. Everyone's
   authenticator codes depend on it.
6. **Leave to the owner:** running `bootstrap-admin` (it shows a password), and adding and using a
   passkey (it needs their finger, face or PIN).
7. **Ask before** `nixos-rebuild switch` on a server people are using. It restarts the app.
8. **Don't work around a failed check** by turning off the firewall, certificate checks or
   two-factor sign-in, or by adding security headers in NGINX.

## Ask the owner

| Question | Why |
| --- | --- |
| What address will people type, such as `calendar.example.com`? | A name of its own. Not an IP address, and not a path like `example.com/calendar`: the app only works at the top of a name. |
| Can the internet reach this server on port 80 at that name? | Decides how to get the [certificate](#2-choose-how-to-get-the-certificate). |
| If not, who runs the name's DNS, and is there an API token for it? | The same. |
| What email address should Let's Encrypt have? | It asks for a contact. |
| Is NGINX on the same machine as the app? | If not, see [NGINX on another machine](#nginx-on-another-machine). |
| Do people add passkeys already, at another address? | Those stop working. Each person signs in with their password and code and adds a new one. |

Then check that the name leads to the server, from a computer that will use the app:

```sh
getent hosts calendar.example.com     # the server's address
```

## NixOS

These steps were checked with NixOS 26.05. Replace `calendar.example.com` everywhere.

### 1. Get the app running

Follow [deployment.md](deployment.md): Postgres, the two-factor key, the service and
[First install](deployment.md#first-install). Three things to watch:

- **Take `PUBLIC_URL` out of the service there.** The module in step 3 sets it. Set in both
  places with different values, the rebuild stops with "conflicting definition values".
- **No media share?** Remove `FILE_ROOT`, `ReadWritePaths` and `SupplementaryGroups` from the
  service. It can't start when that folder or group doesn't exist.
- **Protect the binary from garbage collection.** A binary copied to `/opt` still uses libraries
  in `/nix/store`, and NixOS may clean those up. Build it with `nix build` and keep a link to the
  build. Do this at every upgrade too:

  ```sh
  nix --extra-experimental-features 'nix-command flakes' build     # in a checkout of this repo
  sudo install -d /opt/media-calendar-manager
  sudo nix-store --add-root /opt/media-calendar-manager/keep -r "$(readlink -f result)"
  sudo install -m 755 result/bin/media-calendar-manager /opt/media-calendar-manager/
  ```

**Check**, on the server:

```sh
systemctl is-active media-calendar-manager                                       # active
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3000/login             # 200
```

### 2. Choose how to get the certificate

Browsers refuse passkeys on a page with a certificate warning, even when someone clicks past it.
So a self-signed certificate is no use.

- **A. The internet can reach port 80 at the name:** Let's Encrypt, with nothing to add to step 3.
- **B. It can't, but the name is a real one** (an office or home server): Let's Encrypt through
  DNS. The name's public DNS then only needs a record Let's Encrypt can read, which NixOS adds
  and removes itself.
- **C. The company has its own certificate**, or its own authority that every phone and computer
  trusts.

### 3. Add NGINX

Save this as `media-calendar-nginx.nix` beside `configuration.nix`, and add
`./media-calendar-nginx.nix` to its `imports`. In a flake, `git add` the file too, or Nix won't
see it.

```nix
{ ... }:
let
  host = "calendar.example.com";       # what people type
in
{
  # Turns on passkeys. They belong to this exact address.
  systemd.services.media-calendar-manager.environment.PUBLIC_URL = "https://${host}";

  security.acme = {
    acceptTerms = true;                # Let's Encrypt's terms: the owner agrees to them
    defaults.email = "admin@example.com";
  };

  services.nginx = {
    enable = true;
    recommendedTlsSettings = true;
    virtualHosts.${host} = {
      enableACME = true;
      forceSSL = true;                 # plain http is sent on to https
      locations."/" = {
        proxyPass = "http://127.0.0.1:3000";
        # Sends Host, X-Forwarded-For and X-Forwarded-Proto. The app needs all three.
        recommendedProxySettings = true;
        extraConfig = ''
          # The app sees plain HTTP, so NGINX marks its session cookie as HTTPS only.
          proxy_cookie_flags ~ secure;

          # Uploads: no limit here, because the app has its own for each file (UPLOAD_LIMIT_MB),
          # and one upload may hold several files. They go straight through to the app.
          client_max_body_size 0;
          proxy_request_buffering off;

          # Time to save a big upload or look through the NAS.
          proxy_read_timeout 600s;
          proxy_send_timeout 600s;
        '';
      };
    };
  };

  # 80 and 443 only. Never open 3000: that is the app without HTTPS.
  networking.firewall.allowedTCPPorts = [ 80 443 ];
}
```

If the configuration already has `security.acme.defaults.email`, leave that part out.

**For B**, also add this module (or its two settings), with the provider's name from
[lego's list](https://go-acme.github.io/lego/dns/):

```nix
{
  services.nginx.virtualHosts."calendar.example.com".acmeRoot = null;   # DNS, not port 80
  security.acme.certs."calendar.example.com" = {
    dnsProvider = "cloudflare";
    environmentFile = "/var/lib/secrets/acme-dns.env";
  };
}
```

The owner puts the token in that file, in the form lego's page for the provider shows (for
Cloudflare, `CLOUDFLARE_DNS_API_TOKEN=...`), readable by root only:
`sudo install -m 600 /dev/null /var/lib/secrets/acme-dns.env`, then edit it.

**For C**, replace `enableACME = true;` and leave out `security.acme`:

```nix
{
  services.nginx.virtualHosts."calendar.example.com" = {
    sslCertificate = "/var/lib/nginx-tls/fullchain.pem";      # the certificate, then its chain
    sslCertificateKey = "/var/lib/nginx-tls/key.pem";
  };
}
```

NGINX reads these as the user `nginx`, so not from `/var/lib/secrets`, which only root can open:

```sh
sudo install -d -m 750 -g nginx /var/lib/nginx-tls
sudo install -m 640 -g nginx fullchain.pem key.pem /var/lib/nginx-tls/
```

The group `nginx` exists after the first rebuild with NGINX on. With no NGINX there yet, put the
files in place after that rebuild, then `sudo systemctl restart nginx`.

### 4. Switch over

```sh
sudo nixos-rebuild dry-build      # shows mistakes, changes nothing
sudo nixos-rebuild switch
```

With a flake, add its usual `--flake` part to both.

**Check**, on the server:

```sh
systemctl is-active nginx media-calendar-manager                                 # active, twice
systemctl show media-calendar-manager -p Environment | grep -o 'PUBLIC_URL=[^ ]*'
```

### 5. Check it from outside

Run these on another computer that will use the app. Don't add `-k`: a certificate problem must
show.

```sh
H=calendar.example.com

# 1. Plain http is sent on to https: 301 https://calendar.example.com/login
curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' http://$H/login

# 2. The certificate is good, and the app answers: 200
curl -sS -o /dev/null -w '%{http_code}\n' https://$H/login

# 3. Passkeys are on, for this name: rpId&#34;:&#34;calendar.example.com
curl -s https://$H/login | grep -o 'rpId&#34;:&#34;[^&]*'

# 4. The passkey script comes through: 200 text/javascript; charset=utf-8
curl -s -o /dev/null -w '%{http_code} %{content_type}\n' https://$H/passkeys.js

# 5. The cookie line ends in Secure, there is ONE strict-transport-security line, and ONE
#    content-security-policy line, which has script-src 'self'
curl -s -D - -o /dev/null https://$H/login | grep -iE '^(set-cookie|strict-|content-security)'

# 6. The app can't be reached around NGINX: this must fail
curl -m 5 http://$H:3000/login
```

Then check that the app sees people's own addresses. Have someone type a wrong password once, on
that other computer, and on the server run:

```sh
sudo -u postgres psql media_calendar -c "SELECT occurred_at, ip_address FROM audit_events
  WHERE action = 'auth.login_failed' ORDER BY pkid DESC LIMIT 1"
```

It must show that computer's address (or its office's internet address), not `127.0.0.1`. Otherwise
all visitors count as one, and 20 wrong passwords from anyone lock everybody out for a while.

### 6. Hand over to the owner

Ask the owner to do this in a browser on their own phone or computer:

1. Open `https://calendar.example.com` and sign in with their password (and code, if they use
   one). For the first admin, `bootstrap-admin` gives the first password
   ([First install](deployment.md#first-install)).
2. Open **Two-factor** (an admin without it is taken there), type their password under
   **Passkeys**, and press **Add a passkey**. Give it a name and press **Make the passkey**.
3. Sign out, and press **Sign in with a passkey**. They should land on the dashboard.
4. Add a second passkey on another device, or set up an authenticator app, in case the first is
   lost.

It is done when step 3 works. To see it on the server:

```sh
sudo -u postgres psql media_calendar -c "SELECT occurred_at, action, changes FROM audit_events
  WHERE action LIKE 'auth.%' ORDER BY pkid DESC LIMIT 5"      # auth.login {"with": "passkey", ...}
```

Remind the owner to keep a copy of the two-factor key somewhere other than the database backups.

## When something is wrong

Start with the logs: `journalctl -u media-calendar-manager -u nginx -n 100 --no-pager`.

| What you see | Why, and what to do |
| --- | --- |
| No "Sign in with a passkey" button, and check 3 prints nothing | `PUBLIC_URL` isn't set for the running app. Look at the check in step 4, then restart the service. |
| Check 3 is right, but there is still no button | The browser is too old, or the page isn't on `https`. Or `/passkeys.js` doesn't come through, or a policy added in NGINX blocks it (checks 4 and 5). |
| "No passkey was used" or "No passkey was made" at once | The address bar and `PUBLIC_URL` have different names, or the browser doesn't trust the certificate. |
| The device accepts, then the app refuses, and the log says `a passkey was refused` | The address differs in its port or in `http`/`https`. `PUBLIC_URL` must match the address bar exactly. |
| **Show a QR code for my phone** shows no code, or asks for a security key | The browser draws the code. Turn on Bluetooth on the computer and the phone, and use Chrome or Edge: Firefox on Linux can't show one. On NixOS, `hardware.bluetooth.enable = true;` on that computer. |
| Passkeys worked, and stopped after a change of name | They belong to the old name. Each person signs in with their password and code and adds a new one. Someone who had only a passkey needs [a reset](deployment.md#two-factor-sign-in). |
| The app doesn't start: `PUBLIC_URL: passkeys need a name, not an IP address` or `browsers only allow passkeys over https` | Use `https://` and a name. |
| The app doesn't start: a message about `TWO_FACTOR_KEY_FILE` | The key is missing or isn't 32 bytes of base64. If it once existed, restore it from its backup; don't make a new one. |
| 502 Bad Gateway | The app isn't running, or is on another port. Use `127.0.0.1` in `proxyPass`, not `localhost`: the app listens on IPv4 only. |
| A certificate warning | Let's Encrypt hasn't given one yet, and NixOS uses a self-signed one meanwhile. See `systemctl list-units --all 'acme-*'` and `journalctl -u 'acme-*'`. For A, port 80 must be reachable and every DNS record for the name, IPv6 (AAAA) included, must lead here. Fix the cause before trying again: Let's Encrypt limits failed attempts. |
| `413 Request Entity Too Large` on an upload | `client_max_body_size` isn't in the `location` that serves the app. |
| The audit log shows `127.0.0.1`, or the other proxy, for everyone | The headers don't arrive, or the proxy isn't in `TRUSTED_PROXIES`. |
| `strict-transport-security` or `content-security-policy` appears twice | NGINX adds its own. Take that out for this site: the app sends the right ones, and two policies block each other. |

## NGINX on another machine

- On the app's machine, set `TRUSTED_PROXIES` to NGINX's address as the app sees it, and let only
  that address reach port 3000:

  ```nix
  {
    systemd.services.media-calendar-manager.environment.TRUSTED_PROXIES = "10.0.0.2";
    networking.firewall.extraInputRules = "ip saddr 10.0.0.2 tcp dport 3000 accept";
    networking.nftables.enable = true;     # extraInputRules needs it
  }
  ```

  Ask before turning on nftables on a server that has its own iptables rules, or runs Docker.
- Set `PUBLIC_URL` on the app's machine, and put the rest of step 3 on NGINX's, with the app's
  address in `proxyPass`.
- The part between the two is plain HTTP, passwords included. Use a network you trust, or a VPN
  such as WireGuard.

The same goes for another proxy in front of NGINX: add its address to `TRUSTED_PROXIES` as well.
The app takes single addresses, not ranges.

## Not on NixOS

Set `PUBLIC_URL=https://calendar.example.com` in the app's environment and restart it. Get a
certificate (certbot, for example), then use this site, which needs NGINX 1.19.3 or newer:

```nginx
server {
    listen 80;
    listen [::]:80;
    server_name calendar.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    listen [::]:443 ssl;
    server_name calendar.example.com;

    ssl_certificate     /etc/letsencrypt/live/calendar.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/calendar.example.com/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # HTTPS-only session cookie; the app can't tell by itself behind a proxy.
        proxy_cookie_flags ~ secure;

        # Uploads: the app has its own limit for each file (UPLOAD_LIMIT_MB).
        client_max_body_size 0;
        proxy_request_buffering off;
        proxy_read_timeout 600s;
        proxy_send_timeout 600s;
    }
}
```

Run `sudo nginx -t`, then `sudo systemctl reload nginx`. Open ports 80 and 443 in the firewall and
keep 3000 closed: the app listens on every address of the machine. Then do steps 5 and 6 above.
