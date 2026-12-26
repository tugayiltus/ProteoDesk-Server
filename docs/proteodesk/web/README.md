# ProteoDesk web administration guide

| | |
|---|---|
| Audience | Web administrators |
| Status | First version: setup, sign-in, second factor, accounts, groups, devices, control roles, strategies, device IDs, connections, logs, updates, address books and API tokens. There is no release yet |
| Tested | Chromium and WebKit on macOS arm64, with the console from the [server guide](../server/README.md#run-the-console-for-a-test) |
| Not tested | Firefox, Microsoft Edge, mobile browsers |
| Last verified | 2026-12-26 |

The console is for administration only. Remote sessions stay in the native clients. "The client" means the ProteoDesk client or a stock RustDesk client.

You need the console address and, the first time, a setup code from the server operator.

## Create the first administrator

1. Open the console address followed by `/setup/`.
2. Enter the **Setup code**, a **User name** and a password of at least 12 characters, twice.
3. Select **Create administrator**.

Expected result: the **Accounts** page opens and shows your account. The code works once and expires after 24 hours.

## Sign in and out

Open the console address, enter your user name and password and select **Sign in**. If your account has a second factor, the console then asks for a code. Administrators see the pages for their work. Everyone else sees only **My account**. To leave, select **Sign out**.

After 10 failed attempts for one user name from one address, wait up to 15 minutes.

## Protect your account with a second factor

You need an authenticator app that supports time-based codes (TOTP) with six digits. The server operator must have [created the key for secrets](../server/README.md#create-and-change-the-key-for-secrets).

1. Open **My account** and select **Set up**.
2. Enter your password and select **Continue**.
3. Scan the picture with the app, or type the **Key** into it.
4. Enter the **Code** that the app shows and select **Turn on**.
5. Keep the ten recovery codes in a safe place. They are not shown again.

Expected result: **The second factor is on**. Your other sessions have ended. From now on the console and the client ask for a code after the password. Each code works once.

Without the app, enter a recovery code in the console. Recovery codes do not work in the client. **New recovery codes** replaces all old ones, and **Remove** turns the second factor off. Both need your password.

### Without an app: a code by email

An authenticator app is safer. This way needs [email to be set up](#set-up-email).

1. Open **My account** and select **Add address**.
2. Enter your email address and your password and select **Send code**.
3. Enter the **Code** from the message within 5 minutes and select **Confirm**.

Expected result: **The second factor is on** with your address. Your other sessions have ended. From now on every sign-in in the console and in the client sends a new code to this address. A code works once, for 5 minutes, and takes five tries. There are at most 10 messages in 15 minutes.

If you set up an app later, only the app counts. **Remove address** turns the code by email off.

### Your sessions

**Sessions** on the same page lists where you are signed in. **End** closes one of these sessions.

## Require a second factor

Global administrators only.

1. Set up your own second factor first.
2. Open **Accounts** and choose under **Accounts that need a second factor**: **Nobody**, **Administrators** or **Everyone**.

The change works at once. Sessions that were opened without a second factor end for the accounts that need one. These people sign in to the console and set it up under **My account**. Until then the client refuses their sign-in.

If someone lost the app and the recovery codes, or cannot read the email address any more, select **Reset second factor** next to the account. This removes the app and the address. All its sessions end, and the password alone is enough again. Make sure first that the request really comes from that person.

## Set up email

Global administrators only. The service sends codes for the sign-in through your mail server. The connection must be encrypted, and the certificate of the mail server must be valid for its name.

1. Open **Email** and enter the **Mail server**, the **Port** and the **Encryption**. Port 465 is usual for **TLS from the start**, port 587 for **STARTTLS**.
2. Enter the **User name** and the **Password** if the mail server needs a sign-in. The server operator must have [created the key for secrets](../server/README.md#create-and-change-the-key-for-secrets).
3. Enter the **Sender** address and select **Save**.
4. Enter your own address under **Send a test message to** and select **Send**.

Expected result: **The message was sent**, and it arrives. The password is never shown again. If you change the server, the port or the user name, enter it again.

While the mail server does not work, people who use a code by email cannot sign in. Keep an authenticator app for at least one administrator.

| Message | What to do |
| --- | --- |
| The mail server cannot be reached | Check the name, the port and the firewall |
| The mail server did not answer in time | Check the port and the encryption. The service stops after 15 seconds |
| The mail server has no valid certificate for this name | Enter the name that is in the certificate. For your own certificate authority see [the settings of the service](../server/README.md#run-the-management-api-for-a-test) |
| The mail server does not offer the encryption that is needed | Choose the other **Encryption**, or turn on encryption at the mail server |

## Let people sign in with their company account

Global administrators only. People can sign in with an account at an OpenID Connect provider. This was tested with Keycloak 26.8. Microsoft Entra ID uses the same standard, but was not tested with a real tenant.

The server operator must first have set the [public address](../server/README.md#run-the-management-api-for-a-test) and [created the key for secrets](../server/README.md#create-and-change-the-key-for-secrets).

1. Open **Sign-in providers**. The page shows the redirect address of this service.
2. At the provider, register a confidential client (a "web" application) with exactly this redirect address. Note its client ID and secret.
3. Select **Add provider**. Enter a **Name**, which people see on the button, and the **Issuer**, the **Client ID** and the **Client secret** from the provider. The issuer must be the exact text that the provider uses for itself.
4. Choose who gets an account:
   - Without **Create an account at the first sign-in**, only people whom you invite can sign in.
   - With it, everyone whom the provider lets in gets an ordinary account. Limit at the provider who may use this service.
5. Select **The provider already checks a second factor** only if the provider really asks everyone for one. Otherwise accounts that need a second factor also need the one of this service.
6. If you want, connect **Groups** of the provider to user groups. At each sign-in the membership in these user groups follows the provider. The provider must send the names in the claim `groups`. A group never makes someone an administrator.
7. Select **Save**.

Expected result: the sign-in page shows a button for the provider, and the client shows **Continue with** and its name.

For Entra ID, let the application send only the groups that are assigned to it. Entra ID sends the object ID of a group in place of its name, and leaves out the list when a person is in too many groups. Without the list, the person loses the connected user groups at the next sign-in.

**Move an existing account to the provider:** select **Invite to** and the name of the provider next to the account, and send the code as for a new account. When the person uses it, the password of the account stops working. The last administrator who can sign in with a password keeps it.

**To change their second factor here,** people of a provider must have signed in there in the last ten minutes. Otherwise the page shows **Sign in again with** and the name of the provider, which then asks for the password again. The provider must send the time of the sign-in in the claim `auth_time`. Keycloak does so. For Entra ID, add `auth_time` as an optional claim of the ID token. Without it, these changes stay refused.

**If the provider is down,** only its accounts cannot sign in. Keep one administrator with a password for this case. A person who is removed at the provider keeps an open session for at most 12 hours. Disable the account here to end it at once.

**If you delete a provider,** the sessions of its accounts end. The accounts stay, and each one needs a new invite.

### Sign in on a device with the provider

1. In the client open the sign-in window and select **Continue with** and the name of the provider. The browser opens.
2. Sign in at the provider. The page **Confirm your sign-in** then shows the name, the ID and the network address of the device.
3. Compare the ID with the one in the client. Select **Sign in this device** only if you started this yourself. If someone sent you the address, select **Cancel**.

Expected result: **You are signed in**, and the client shows your address book. The session lasts 12 hours.

## Let people sign in with their password of an LDAP directory

Global administrators only. People sign in with the same user name and password as at your LDAP directory, on the console and in the client. This was tested with OpenLDAP 2.4. The settings for Active Directory were only tested with a substitute that has the same attributes, not with a real domain.

The server operator must first have [created the key for secrets](../server/README.md#create-and-change-the-key-for-secrets). If your directory has a certificate of your own authority, they must also set [`PROTEODESK_PROVIDER_CA_FILE`](../server/README.md#run-the-management-api-for-a-test).

1. In the directory, create a search account that can only read. The service uses it to find people and their groups.
2. Open **Sign-in providers**. Under **Directory** select **Add directory**.
3. Enter a **Name** and the **Address**. `ldaps://` encrypts from the start, and `ldap://` turns on encryption with StartTLS. The service never sends a password without encryption, and it checks the certificate. Use a host name, not an IPv6 address.
4. Enter the full name of the **Search account** and its password, and the **Base** where the search for people starts.
5. For Active Directory leave the other fields as they are. For OpenLDAP enter:
   - **Filter for people**: `(objectClass=inetOrgPerson)`
   - **Attribute of the user name**: `uid`
   - **Attribute of the ID**: **entryUUID**
6. Choose with **Create an account at the first sign-in** whether everyone who matches the filter gets an ordinary account. Without it, only people whom you invite can sign in.
7. If you want, connect **Groups** of the directory to user groups, by their full names. A group must list its members in `member` or `uniqueMember`. Members of a group inside the group do not count, and neither do `posixGroup` groups. A group never makes someone an administrator.
8. Select **Save**. The service signs in to the directory with the search account first, and saves only when that works.

Expected result: people sign in on the usual page with the user name and password of the directory.

The service looks at the directory every 15 minutes. Someone who is gone, is disabled or expired in Active Directory or no longer matches the filter loses every session, and the API tokens stop working. The connected user groups of everyone else are brought up to date.

**Before you change the base or the filter,** make sure that it still finds everyone. Whoever it does not find loses the open sessions at the next check.

**Move an existing account to the directory:** select **Invite to** and the name of the directory next to the account, and send the code. The person enters it, then the user name and password of the directory. From then on the old password does not work. The last administrator who can sign in with a password keeps it.

**If the directory is down,** or the service cannot read a connected group or, in Active Directory, `userAccountControl`, only its accounts cannot sign in, and open sessions go on for at most 24 hours. Keep one administrator with a password for this case.

**If you delete the directory,** the sessions of its accounts end. The accounts stay, and each one needs a new invite.

## Add an account

1. Select **Add account**.
2. Enter the user name and, if you want, a display name. Select **Administrator** only for people who manage the console.
3. Select **Create invite**. The console shows an invite code. Copy it now, because it is not shown again.
4. Send the person the code and the console address followed by `/invite/`.

The person enters the code, chooses a password and selects **Set password**. You never see that password. If the code is lost, select **New invite code**. The old code then stops working.

## Manage accounts

| Action | Effect |
|---|---|
| **Disable** | The person can no longer sign in, and all sessions of the account end |
| **Enable** | The person can sign in again |
| **End sessions** | Signs the account out everywhere. The password stays the same |

Disabling an account does not end a remote session that is already open. New connections by that account are refused if the server operator has [connected the ID server to the console](../server/README.md#let-the-server-decide-who-may-connect).

## Organise accounts and devices in groups

A user group holds accounts. A device group holds devices. Members of a user group see a device when that user group is selected in the device group. Owners always see their own devices.

1. Open **User groups**, enter a **New group name** and select **Add group**.
2. Select **Open** for the group. Enter the **User name of the new member** and select **Add member**.
3. To let members see each other in the client, select **Members see each other in the client**.
4. Open **Device groups** and add a group the same way.
5. Select **Open** for it and choose the user groups under **User groups that see these devices**.
6. Open **Devices** and choose the **Device group** of each device. **None, owner only** takes it out of its group.

Expected result: after a refresh of the device list in the client, members see the device group and its devices. Removing a member, a device or a user group takes the devices away again at the next refresh.

This only decides what people see in their list. To let them connect as well, see the next section.

To correct the owner of a device, select **Change owner** on the **Devices** page. Only administrators can do this.

## Decide who may connect

These rules work only after the server operator has [connected the ID server to the console](../server/README.md#let-the-server-decide-who-may-connect). Until then, everyone who knows the ID and the password of a device can connect, as long as their client is signed out. A signed-in stock client gets `Failed to secure tcp` until the two are connected.

An owner may always connect to their own devices, with no limits from the server. Everyone else needs a control role. Nobody can connect to a device that has no owner, or without signing in to the client. Administrators have no exception.

1. Open **Control roles**, enter a **New role name** and select **Add role**. A new role allows everything.
2. Select **Open** for the role. Under **Allowed on the device**, clear what its holders must not do.
3. Open **Device groups** and select **Open** for the group. Choose the user groups under **User groups that see these devices** first.
4. Under **Connections to these devices**, choose the **Control role** of each user group. **None, see only** keeps the devices visible without connections.

Expected result: a member can connect at the next attempt. The device still asks for its password or for a click, as before.

- A device can forbid more than the role. A role cannot allow what the device forbids.
- Someone who has several roles for one device may do what at least one of them allows.
- Changes apply to new connections. A session that is already open goes on with its old rights.
- Without **Files**, **Tunnel**, **Camera** or **Terminal**, the server refuses that kind of connection at once.

To block one device for everybody, its owner included, open **Devices** and select **Disable**. **Enable** allows connections again.

## See who connected

Open **Connections**. It lists every attempt with the account, the device, the decision and its reason. Group administrators who may assign devices see the connections of the devices in their groups. Select **Refresh** for the newest entries. To see one device, enter its **Device ID** and select **Filter**.

| Status | Meaning |
|---|---|
| **Refused** | The server refused the attempt. The reason is next to it |
| **Allowed, not reported** | The server allowed it, but the device has not reported it |
| **Reached the device** | The device has the connection. The person has not entered the password yet |
| **Not accepted by the device** | It ended before the device accepted it, for example after a wrong password |
| **Started** | The session is open, or the device could not report its end |
| **Ended** | The session is over |

The server writes the account, the device and the decision. The start and end come from the device itself.

Open a connection to write a note. Everyone who sees the connection can read it, but only its author can change it. An empty note is deleted.

## End a session of someone else

Only administrators can do this, and only the ProteoDesk client supports it. There is no released build of it yet.

1. Open **Connections** and open the connection with the status **Started**.
2. Select **Disconnect**.

Expected result: within a few seconds the console shows **The device confirmed the end of the session**. The device has 60 seconds to answer. After that the order expires, and a device that comes back later does not carry it out. A device with a stock client shows that it does not support this.

The status **Ended** comes from a report without proof. If you doubt it, open the connection and select **Disconnect** all the same. The device then confirms that the session is over.

## Read the logs

| Page | Shows |
|---|---|
| **Connections** | Who connected to which device |
| **File transfers** | Transfers that a device reported, with their direction and path |
| **Alarms** | Refused access that a device reported, such as wrong passwords. The same alarm of one device within ten minutes is one record with a count |
| **Administration log** | Every change by an administrator. Only administrators see it |

A device reports a file transfer when it starts. The log does not show whether it succeeded. A transfer of a single file shows its path, but no name in the list of files.

**Download CSV** saves all rows that the filter leaves. The file has the same rows as the list. An apostrophe before `=`, `+`, `-` or `@` keeps a spreadsheet from running the text as a formula. Three files can be written at the same time, each for at most 10 minutes. When a download is refused with **Too many attempts**, try again later.

Connections, file transfers and alarms are deleted after 180 days. To change this, open **Administration log**, enter 7 to 3650 days under **Retention** and select **Set days**. A shorter time deletes older records within an hour, and they cannot be brought back. The administration log itself is never deleted.

## Set client options with a strategy

A strategy is a set of client options. Only administrators see this page. Only a verified device with the ProteoDesk client takes them. There is no released build of it yet.

1. Open **Strategies**, enter a **New strategy name** and select **Add strategy**.
2. Open it, choose **Add an option**, set its value and select **Save options**. An option that is not listed keeps the setting of the device.
3. Choose the strategy as **Assigned strategy** in a device group, or with the button **Strategy** next to an account or a device.

A device takes its own strategy, else the one of its owner, else the one of its device group. They are never mixed. The window of the device shows which one applies, whether the device has applied it and which options it refused.

Each change makes a new revision. To go back, open the strategy and select **Use again** next to an older revision. It becomes the newest one. A strategy that is still assigned cannot be deleted.

## Change the ID of a device

Only administrators can do this, and only for a verified device with the ProteoDesk client.

1. Open **Devices** and select **Change** next to the ID.
2. Enter the **New ID** and select **Change ID**.

Expected result: the new ID is in the list after the device has registered it. Owner, groups, address books and history stay. A device that is off changes its ID after its next start. The request ends without a change when another device holds the ID or after 24 hours.

For up to about 40 seconds after the change, the device cannot be reached under its new ID. No other device gets the former ID until an administrator selects **Free** next to it under **Former IDs**.

## Plan updates

There is no ProteoDesk release yet, so no device gets an update. The policies, releases and results below were tested with test releases. Only the ProteoDesk client for Windows installs updates.

Open **Updates**. **Version distribution** counts the devices of each version, and **Installed versions** lists the devices with their state and policy. The versions come from the devices themselves. **Version history** shows each change. Group administrators see the devices in their groups and change nothing here.

To mark old devices, enter an **Expected version** such as `1.5.5` and select **Set version**. Devices with an older one are **Outdated**. A device with a pinned version is compared with that one.

A device takes its own policy, else the one of its device group, else the one for all devices:

- For all devices: under **Policy for all devices** on this page.
- For a group: open it under **Device groups**.
- For one device: select **Policy** in its row on this page.

| Mode | Meaning |
|---|---|
| **Disabled** | No updates. This is the setting after the installation |
| **Automatic** | Install when an update is there |
| **After approval by an administrator** | Each version waits for an approval |
| **Manual** | Only an administrator starts an update |
| **Security updates only** | Leave out all others |
| **In a time window** | Install on the chosen days between two times in UTC |
| **In stages** | Start with a pilot group, then a percentage of the others. Stop when too many installations fail |
| **Pinned to one version** | Stay on that version |

Choose the mode and select **Save policy**. With **None, the next level counts** a group or a device has no policy of its own.

### Add a release

The server operator first [copies the release to the server](../server/README.md#provide-releases).

1. Open **Updates** and find **Releases**.
2. Enter the **Version in the update folder** and select **Add release**. A release without valid signatures is refused.
3. For the mode **After approval by an administrator**, select **Approve**.

**Pause** stops offering a release to all devices. **Resume** offers it again, also to devices where it failed. A device never gets an older version than its own.

**Update results** lists each installation with its reason when it failed. Select **Only failed updates** to see those alone. A version that failed on a device is not offered to that device again until an administrator starts it or resumes the release. An update also counts as failed when the device:

- says that it installed the version and still asks with an older one
- downloads the package more than ten times without an end

A later report of the device does not take a failure back. In the mode **In stages** too many failures pause the release. At least three devices must have failed, so one device alone cannot stop it.

### Update the server

This needs the [update helper](../server/README.md#update-the-server-with-the-helper). Without it, the page says **No update helper is configured, so the server has to be updated on its host.**

1. Enter the **New version of the server** and select **Check version**.
2. If the version changes the database for good, read the warning and confirm it.
3. Select **Update the server to** with the version.

To update only at quiet times, choose **Update the server only in a window** under **Maintenance window**. Enter days, times and a time zone such as `Europe/Berlin`, and select **Save window**. The window follows the changes to summer time and can go over midnight. Outside of it an update needs a **Reason to update outside of the maintenance window**, which the audit log keeps. Going back does not wait for the window.

The console cannot be reached for a moment, and sessions over the relay of this server break. The page then shows the result. **Go back to the version from before** is possible for 24 hours. When the update changed the database, everything stored since then is lost.

## Let someone manage one group

1. Open the user group, enter the **User name of the new group administrator** and select **Add group administrator**.
2. Choose the rights:

| Right | Allows |
|---|---|
| **See members** | See the accounts of the group |
| **Manage members** | Invite people into the group and disable, enable or sign out its members |
| **Assign devices** | Put devices of members into the device groups that this user group may use |

An account that is also in a group which this administrator does not manage can be removed from the own group, but only a global administrator, or someone with **Manage members** in all its groups, can disable, enable or sign it out.

A group administrator sees only the pages and entries for these rights. Clear all rights to end the access.

**Assign devices** can also give connections: when the user group has a control role for a device group, everyone in it who may connect there can then connect to a device that is put into it. Give this right only to people who may decide that.

## Share an address book

A shared address book gives several people the same list of computers in the client. The entries and tags are changed in the client, not in the console. Personal address books are never shown here.

1. Open **Address books**, enter a **New address book name** and select **Add address book**. You become its owner.
2. Select **Open** for it.
3. Enter a **User name to share with** and select **Share with account**, or choose a **Group to share with** and select **Share with group**. **Everyone** means every account, including later ones.
4. A new share allows reading only. Choose the access next to its name:

| Access | Allows |
|---|---|
| **Read** | See the entries |
| **Read and write** | Also add, change and delete entries and tags |
| **Full control** | Also rename the address book and change its shares, on this page of the console |

Expected result: the address book appears in the client after a refresh. **Remove** takes it away again at the next refresh.

If several shares reach one account, the strongest one counts. People with full control can share only with accounts and groups that they may see, and never with everyone. Only administrators can add an address book, change its owner or delete it. **Delete address book** also deletes its entries and cannot be undone.

Like groups, address books do not allow or block connections.

## Save device passwords in address books

This is off until an administrator allows it. Everyone who can open an address book then gets the passwords saved in it, as readable text on their computer. Taking the access away does not take back a password that somebody already has.

The server operator must first have [created the key for secrets](../server/README.md#create-and-change-the-key-for-secrets).

1. Open **Address books** and find **Saved passwords** below the list.
2. Select **Save passwords in shared address books**, **Save passwords in personal address books** or both.
3. In the client, set the password of a device in the address book. A client that is already open may have to refresh the address book first.
4. To use one password for a whole shared address book, select **Open** for it, enter the **Password for the whole address book** and select **Save password**. A password of a single device comes first.

Expected result: the client connects to the device without asking for the password. **Open** lists the devices with a saved password and the time of the last change, but never the password itself.

When somebody who got or set the passwords loses the access, the list shows "change" with a number next to the address book, and **Open** names these people. An administrator of a group sees only the names of its members, and how many others there are. Change the password on the device, then in the address book. The mark goes away with the new password.

To switch it off, clear the box and confirm **Switch off and delete**. The saved passwords are deleted and cannot be restored. Copies in backups of the database and on the computers of users stay, so change the passwords of the devices too.

A saved password does not replace the rules for connections. A device that a user may not reach stays out of reach.

## Create an API token

An API token lets a script or a setup program do a few tasks without a password. Only administrators see this page.

1. Open **API tokens** and select **Add token**.
2. Enter a **Token name** that says where it is used.
3. Choose the rights:

| Right | Allows |
|---|---|
| **Enroll devices** | A machine adds itself to the device list |
| **Assign owner and device group** | Change the owner and the device group of any device |
| **Add devices to address books** | Add and change entries in any shared address book |

4. Choose how long it is **Valid for** and select **Create token**.
5. Copy the token from the window. It is not shown again.

Expected result: the token is in the list as **Active**, and **Last used** shows a time after its first use. **Revoke** ends it at once and for good.

Put only tokens with **Enroll devices** alone on the machines that you set up. The other two rights reach every device and every shared address book, so keep them on a computer of an administrator.

A token does not end with a new password or with **End sessions**. It is **Suspended** while the account that created it is disabled or is no longer an administrator, and works again afterwards. Revoke it when it is no longer needed.

To use a token, see the [client deployment guide](https://github.com/tugayiltus/ProteoDesk/blob/proteodesk/develop/docs/proteodesk/client/README.md) and the [command line tool](../server/README.md#assign-devices-from-a-script).

## Problems

| Symptom | Action |
|---|---|
| You are back on the sign-in page | Your session ended. Sign in again |
| Setup code refused | It was used, replaced or is older than 24 hours. Ask the server operator for a new one |
| No administrator can sign in | The server operator can [create a recovery code](../server/README.md#get-back-in-as-administrator) |
| **Another account already has your user name** | An administrator selects **Invite to** and the name of the provider next to the existing account. Make sure first that both belong to the same person |
| **The provider cannot be reached** | The provider is down, its issuer is wrong, or its certificate is not trusted. The log of the API shows the cause |
| A token stopped working | Look at its status under **API tokens**. An expired or revoked token cannot be used again. Add a new one |

## Not available yet

Releases cannot be downloaded or uploaded in the console. The server operator copies them to the server.
