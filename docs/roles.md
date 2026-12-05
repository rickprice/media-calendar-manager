# Standard roles

A new installation starts with fifteen roles for the usual jobs in a YouTube and Facebook video production company (migration `0025_standard_roles.sql`). They are ordinary roles: an admin can rename, change or archive any of them under **Admin > Roles**, or add new ones. No groups or grants come with them, since who does which job, and where, is each company's choice.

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
- **Appointments, modify**: uploading footage to a shoot.
- **Packing, modify**: checking gear out and in.
- **Talent or Locations, insert and modify**: filing and replacing signed releases for that person or place. The **Releases** screen is the list of releases and clearances each video needs.
- **Templates, insert**: saving a video as a new template.

## A starting setup

One group per job keeps things easy to follow. For a company with one calendar called Main brand:

| Group | Role | Granted |
| --- | --- | --- |
| Producers | Producer | Company-wide |
| Editors | Video editor, Assistant editor | Main brand calendar |
| Camera crew | Camera operator | Company-wide |
| Social team | Channel manager | Main brand calendar (or one channel each) |
| Gear room | Gear manager | Company-wide |

A person in two groups gets both sets of permissions. When someone leaves a job, end their group membership; when the job changes, change the role once and everyone in it follows.

## Keeping this up to date

A new screen should be added to the roles that need it in its own migration, and to the table above. The test `tests/standard_roles.rs` fails if a screen has no role that can change it, or if Viewer can't see it.
