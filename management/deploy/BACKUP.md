# Back up and restore the server

A backup has the database, the key pair of the server, the certificate, the settings and the client updates. Every pull
request that changes these steps runs exactly these commands, on Ubuntu 24.04 with amd64 and arm64. The commands are for
the folder with the source. In the folder of a [bundle](README.md#install-without-the-internet) write `./backup.sh` and
`./restore.sh` instead.

## Two things in two places

A backup consists of two parts:

| Part | Here in | What it opens |
| --- | --- | --- |
| the backup | `/srv/proteodesk-backup` | the private key of the server and the password of the database are in it |
| the key for secrets | `/srv/proteodesk-backup-key` | the secrets in the database, such as saved passwords of devices and second factors |

**Keep the key for secrets in another place than the backups**, for example in a password manager or on a disk in a
safe. Whoever has both can read all secrets. Whoever has only the key can do nothing with it. Without the key the
backup cannot be restored, so do not lose it either. It stays the same from one backup to the next, unless you change it.

Both folders are on the server after the backup. Copy them to two other places, because a backup on the same disk is lost
with it. Only root can read them, and nobody else needs to.

## Make a backup

```bash
sudo management/deploy/backup.sh --installation /srv/proteodesk \
    --to /srv/proteodesk-backup --sealing-key-to /srv/proteodesk-backup-key
```

The server cannot be used for the time of the copy, usually some seconds. Sessions that are open go on. The program loads
the backup once into an empty database, so a backup that it reports was readable. It prints the two names: the folder
`proteodesk-DATE` and the key `proteodesk-DATE.key`.

It does not back up regularly by itself. The images are not in the backup.

## Restore on the same computer

After a mistake or a failed change. What changed after the backup is lost:

```bash
name=$(sudo ls /srv/proteodesk-backup | tail -n 1)
sudo management/deploy/restore.sh --backup "/srv/proteodesk-backup/$name" \
    --sealing-key "/srv/proteodesk-backup-key/$name.key" --installation /srv/proteodesk --replace
```

`name` is the newest backup. For another one, write its name. When the restore fails, the server from before starts
again. When it works, the output names the folder and the database from before. Delete them when you no longer need them.

A restore never gives back access that somebody lost after the backup:

- Everybody signs in again. API tokens, one-time codes and recovery codes have ended.
- An account that is disabled or missing on the present server is disabled. One with another password, provider or second
  factor needs a new invitation.
- A device that is disabled or missing, or has another owner, group or key, is disabled. Enable it in the console.

## See the version of a backup

A new computer needs the images of the version that made the backup. This prints their names, and the last part of each
name is the commit of the source:

```bash
name=$(sudo ls /srv/proteodesk-backup | tail -n 1)
sudo tar --extract --to-stdout --file "/srv/proteodesk-backup/$name/files.tar" images.env
```

## Restore on a new computer

After the loss of the old one. The name in DNS has to lead to the new computer.

1. [Get the source](README.md#get-the-source), switch to the commit of the backup with `git checkout --recurse-submodules`
   and [build the images](README.md#build-the-images). Do not run `setup.sh`.
2. Copy the backup to `/srv/proteodesk-backup` and its key to `/srv/proteodesk-backup-key`.
3. Restore into the folder that is not there yet:

```bash
name=$(sudo ls /srv/proteodesk-backup | tail -n 1)
sudo management/deploy/restore.sh --backup "/srv/proteodesk-backup/$name" \
    --sealing-key "/srv/proteodesk-backup-key/$name.key" --installation /srv/proteodesk
```

The server starts, and the clients find it without a change. Here nobody knows what was disabled after the backup, so
check the accounts and devices in the console at once.

The old server must not run at the same time: both have the same key.
