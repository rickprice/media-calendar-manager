# Google Calendar sync

Shoots, releases and deadlines can appear on Google Calendar, on one Google calendar or several. The app is in charge: Google is a second place to see the plan and, for shoots, to change it from a phone.

## What happens

- **To Google:** a change made anywhere in the app reaches Google within about ten seconds. Entries from 30 days ago to a year ahead are sent.
- **From Google:** the server reads each Google calendar every 60 minutes. An admin changes that under Admin > Settings (5 minutes to a week, or never). People with Modify on the **Calendar sync** screen can press **Read Google now** there.

| Done in Google | What the app does |
| --- | --- |
| A shoot's time, title, place or notes changed | Changes the shoot. If that doesn't fit (someone would be double-booked), nothing changes, Google is put right, and it is listed on Calendar sync with the reason. |
| A shoot changed both here and in Google since the last read | Parts changed on one side only are kept. Where both changed the same part, the app's version stays and Calendar sync offers Google's. |
| A shoot deleted | Nothing yet. Calendar sync asks: archive the appointment, or put it back in Google. |
| A new event titled `Shoot: …` or `Appointment: …` | Listed on Calendar sync. Someone picks its video and adds it, or dismisses it. Naming the video, series or episode (`Shoot: Hope, E014`) picks the video for them. |
| A release or deadline changed or deleted | Put back. Those are worked out from the series' schedule, so change them in the app. |
| Any other event | Ignored. |

Repeating events are not read. A repeat added to a shoot in Google is removed.

A shoot's title in Google is its name with the video in brackets. Its notes come first in the description, above a `---- Media calendar ----` line; the app rewrites what is below the line. Notes over 7,000 characters are cut in Google, and then only the app can change them.

## Who can do what

Anyone who can edit the Google calendar can move the shoots on it, whatever their role here, because Google doesn't tell the app who made a change. So:

- Share it for editing only with people you trust to move shoots. Others can have "See all event details".
- Or turn off **Changes made in Google change shoots here** on the Google calendar. Then it is publish only, and every change is put back.
- Everyone the calendar is shared with sees what is sent there, shoot notes included. Talent and crew names are not sent, unless someone types them in a name or in the notes.

In the audit log, a change from Google has no person against it, and a `google.change` entry beside it. Answers on the Calendar sync page name the person who gave them. They also need the matching permission on Appointments: Insert to add a new shoot, Modify to take a change, Delete to archive.

## Setting it up

You need a Google account (a free one works) and about ten minutes. The app signs in as a *service account*, a Google account for programs, so nobody's own password or account is involved.

1. In the [Google Cloud console](https://console.cloud.google.com/), make a project (any name) and turn on the **Google Calendar API** for it.
2. Under IAM & Admin > Service Accounts, create a service account. It needs no roles.
3. On its Keys tab, add a key of type JSON. A file downloads. It is a password: don't email it or put it in the repository.
4. Put the file on the server where only the app can read it, and name it in the app's environment as `GOOGLE_SERVICE_ACCOUNT_FILE` (see below). Restart the app.
5. In Google Calendar, make a calendar for the app, such as "Production". Under its settings, share it with the service account's address (Admin > Settings shows it) and choose **Make changes to events**. A Google Workspace may block sharing outside the company; its administrator can allow it.
6. In the app, under Admin > Google calendars, add it by its **Calendar ID** (in its Google settings, under Integrate calendar).
7. Under Admin > What goes to Google, pick what goes there: shoots, releases, deadlines (finish, upload by, milestones), or stage and shoot need deadlines, for each of your calendars.

Several kinds, and several of your calendars, can go to the same Google calendar. Each kind can also have its own, so people can show, hide and colour them separately. Moving a kind to another Google calendar moves its events.

On NixOS, let systemd hand the app the key, so the file itself can stay readable by root only:

```nix
systemd.services.media-calendar-manager = {
  serviceConfig.LoadCredential = "google.json:/etc/secrets/media-calendar-google.json";
  environment.GOOGLE_SERVICE_ACCOUNT_FILE = "%d/google.json";
};
```

The server needs to reach `www.googleapis.com` and `oauth2.googleapis.com`. Google never connects to the server.

A test copy of the database would send to the same Google calendars: leave `GOOGLE_SERVICE_ACCOUNT_FILE` out of its environment.

## If something is wrong

The Calendar sync page shows a problem beside the Google calendar it is about. Sending is tried again after 1, 2, 4… minutes, up to an hour.

- **Google can't find this calendar:** the Calendar ID is wrong, or the calendar isn't shared with the service account.
- **The service account may not change this calendar:** it is shared to look at only.
- **Google didn't accept the service account's key:** the key was deleted in Google Cloud, or the server's clock is wrong.

If the key file can't be read, the app doesn't start, and its log says why.

Google's free tier allows 5,000 requests a day for a project. The app sends one for each entry that changes and one or two for each read, so only a very large first send could come near that.
