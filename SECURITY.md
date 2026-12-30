# Security

Please report vulnerabilities privately through [GitHub security advisories](https://github.com/AzazaTrololo/Litedroid/security/advisories/new), not in a public issue. Only the latest release gets fixes.

Good to know:

- The API listens on `127.0.0.1` only and needs the token from `%LOCALAPPDATA%\litedroid\api-token`. Whoever has the token controls the phones. Do not forward the port to other computers.
- Proxy addresses are stored with their passwords in `settings.json` of each phone, readable by your Windows account.
- With root switched on, every app inside that phone can use it.
