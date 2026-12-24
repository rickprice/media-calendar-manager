# Standard roles

A new installation starts with fifteen roles for the usual jobs in a YouTube and Facebook video production company (migration `0025_standard_roles.sql`). They are ordinary roles: an admin can rename, change or archive any of them under **Admin > Roles**, or add new ones. Eleven starter groups come with them, one per department, each already holding its roles company-wide (see "Starter groups" below). The groups start empty: an admin adds people under **Admin > Groups**.

How access works in one paragraph: a **role** says *what* (for each screen, view, insert, modify or delete, where delete means archive). A **grant** says *where* and *when*: it gives a **group** a role across the whole company, on one calendar, or on one channel. People are members of groups, and everything their groups' roles allow adds up. See [data-model.md](data-model.md), "Access".

## Admin and Auditor

These two are not in the list below because they are not screen roles. They are system roles given to a person under **Admin > Users**, and nobody holds both at once.

- **Admin**: everything on every screen, and the only one who manages users, calendars, channels, groups, roles, grants and settings.
- **Auditor**: views every calendar screen and its history on the calendars listed for them, and changes nothing.

## The roles

**Calendar roles** cover one calendar's work. Grant them on a calendar, or company-wide to cover every calendar.

| Role | The job |
| --- | --- |
| Producer | Runs a calendar's shows end to end: plans series and videos, schedules, publishes, and reads the calendar's history. The only standard role with History. |
| Production coordinator | Schedules shoots: appointments, shoot needs, packing lists, milestones, and the releases each video needs. |
| Writer | Writes the rundown: adds and changes segments. |
| Video editor | Cuts the videos: manages assets and found files, updates segments and milestones, moves videos on, makes starter Kdenlive projects and runs the Kdenlive sync. |
| Assistant editor | Ingests and logs footage: uploads to shoots, adds and matches found files, adds assets. |
| Graphic designer | Makes thumbnails, titles and graphics: adds and changes assets. |
| Camera operator | Shoots: sees their appointments, packing and kit, checks gear out and in, uploads footage, and files signed talent and location releases on set. |
| Channel manager | Publishes: schedules and changes publications. Can be granted on a single channel, which opens only that channel's publications. |
| Clearances coordinator | Clears rights: tracks the releases and clearances each video needs and files the signed forms. |
| Viewer | Read only: sees every screen except History and changes nothing. For clients, sponsors and anyone who just needs to look. |

**Company roles** look after things every calendar shares. Grant them **company-wide**.

| Role | The job |
| --- | --- |
| Gear manager | Equipment, kits and rentals, and packing and gear check-out and check-in on every calendar. |
| Resource manager | Crews, rooms and studios, and vendors. |
| Talent coordinator | The talent list, booking talent into shoots, and their signed releases. |
| Location manager | The locations list and signed location releases. |
| Workflow designer | Builds and publishes workflows, and keeps the video and segment templates. |

## Where to grant a role

Equipment, Kits, Crews, Rooms and studios, Vendors, Talent, Locations and Workflows (marked \* below) belong to no calendar. Only a company-wide grant reaches them: the same role granted on a calendar opens that calendar's screens and silently skips these. So:

- A Producer granted on the Main brand calendar runs Main brand and sees nothing of the company lists. Granted company-wide, a Producer also looks up gear and crews and adds talent and locations.
- A Camera operator usually needs a company-wide grant, so they can see kits and file signed releases on set.
- Company roles that also touch calendar screens (Gear manager packs on every calendar, Talent coordinator books into every calendar's appointments) do so everywhere, because their grant is company-wide.
- A Channel manager granted on one channel sees and changes only that channel's publications.

## Who can do what

V = view, I = insert, M = modify, D = delete (archive), · = no access. \* = company screen.

| Screen | Producer | Prod. coord. | Writer | Video editor | Asst. editor | Graphic designer | Camera op. | Channel mgr. | Clearances | Viewer | Gear mgr. | Resource mgr. | Talent coord. | Location mgr. | Workflow designer |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Series | VIMD | V | V | V | V | V | · | V | V | V | · | · | V | · | V |
| Videos | VIMD | V | V | VM | V | V | V | V | V | V | · | · | V | · | V |
| Rundown | VIMD | V | VIMD | VM | V | V | V | · | V | V | · | · | · | · | V |
| Assets | VIMD | V | V | VIMD | VIM | VIM | V | V | V | V | · | · | · | · | · |
| Found files | VM | · | · | VM | VM | · | · | · | · | V | · | · | · | · | · |
| Publishing | VIMD | V | · | V | · | · | · | VIMD | · | V | · | · | · | · | · |
| Milestones | VIMD | VIM | V | VM | V | V | · | V | · | V | · | · | · | · | · |
| Appointments | VIMD | VIMD | V | V | VM | · | VM | · | V | V | V | V | VIM | V | · |
| Calendar sync | VM | VM | · | · | · | · | VM | · | · | V | · | · | VM | · | · |
| Shoot needs | VIMD | VIMD | · | · | · | · | V | · | · | V | V | V | · | · | · |
| Packing | VIMD | VIMD | · | · | · | · | VM | · | · | V | VIMD | · | · | · | · |
| Templates | VIMD | V | V | V | · | · | · | · | · | V | · | · | · | · | VIMD |
| Releases | VIMD | VIM | · | V | · | · | V | V | VIMD | V | · | · | V | V | · |
| History | V | · | · | · | · | · | · | · | · | · | · | · | · | · | · |
| Equipment \* | V | V | · | · | · | · | V | · | · | V | VIMD | V | · | · | · |
| Kits \* | V | V | · | · | · | · | V | · | · | V | VIMD | V | · | · | · |
| Crews \* | V | V | · | · | · | · | · | · | · | V | · | VIMD | · | · | · |
| Rooms and studios \* | V | V | · | · | · | · | · | · | · | V | · | VIMD | · | V | · |
| Vendors \* | V | V | · | · | · | · | · | · | · | V | VIM | VIMD | · | · | · |
| Talent \* | VIM | V | · | · | · | · | VI | · | VIM | V | · | · | VIMD | · | · |
| Locations \* | VIM | V | · | · | · | · | VI | · | VIM | V | · | · | V | VIMD | · |
| Workflows \* | V | · | · | · | · | · | · | · | · | V | · | · | · | · | VIMD |

What some permissions open, beyond their own screen:

- **Videos, modify**: moving a video through its workflow, and making its starter Kdenlive project.
- **Assets, insert**: running the Kdenlive sync, and adding found files as assets (with Found files, modify).
- **Found files, modify**: looking for new files now, uploading into a calendar's inbox, and moving inbox files into their shoots' folders. Filing a signed release found there also needs insert on Talent or Locations.
- **Appointments, view**: a shoot's slate.
- **Appointments, modify**: uploading footage to a shoot.
- **Calendar sync, modify**: reading Google Calendar now, and answering what was changed there. An answer that changes a shoot also needs that permission on Appointments ([google-calendar.md](google-calendar.md)).
- **Packing, modify**: checking gear out and in.
- **Talent, view**: Scanned paperwork, and a blank talent release (Locations, view: a blank location release).
- **Talent or Locations, insert and modify**: printing release forms, and filing and replacing signed releases for that person or place. Insert also adds a new person or place from any form that picks one. The **Releases** screen is the list of releases and clearances each video needs.
- **Templates, insert**: saving a video as a new template.

## Starter groups

Each group holds its roles **company-wide**, from the day the database was set up, so a person added to a group can do the job on every calendar straight away. The groups start with no members.

| Group | Roles it holds |
| --- | --- |
| Producers | Producer |
| Production office | Production coordinator, Clearances coordinator, Talent coordinator, Location manager |
| Writers | Writer |
| Post-production | Video editor, Assistant editor |
| Assistant editors | Assistant editor |
| Graphics | Graphic designer |
| Camera crew | Camera operator |
| Social team | Channel manager |
| Gear room | Gear manager |
| Operations | Resource manager, Workflow designer |
| Viewers | Viewer |

A person in two groups gets both sets of permissions. When someone leaves a job, end their group membership; when the job changes, change the role once and everyone in it follows.

**With more than one calendar**, a company-wide grant covers them all. To keep a team to one calendar, end the group's company-wide grant and grant the role on that calendar instead, or make a second group (for example "Post-production, Main brand"). Company roles (Gear manager, Resource manager, Talent coordinator, Location manager, Workflow designer) should stay company-wide. A Channel manager can be granted on just one channel.

A group or role that an admin had already made with one of these names, before the update, is left as it was and gets no grants from it.

## Keeping this up to date

A new screen should be added to the roles that need it in its own migration, and to the table above. The test `tests/standard_roles.rs` fails if a screen has no role that can change it, if Viewer can't see it, or if a role has no starter group holding it.
