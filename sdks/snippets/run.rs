use mindoodb::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

#[derive(Serialize, Deserialize)]
struct Film { title: String }
#[derive(Serialize, Deserialize)]
struct Item { title: String }
#[derive(Serialize, Deserialize)]
struct Invoice { r#type: String }
#[derive(Serialize, Deserialize)]
struct Site { title: String }

static BAR: AtomicU64 = AtomicU64::new(0);
static LISTS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static BUTTON: AtomicBool = AtomicBool::new(false);
fn show_progress(part: f64) { BAR.store((part * 100.) as u64, SeqCst) }
fn show_list(rows: Vec<Doc<Item>>) -> bool { let mut l = LISTS.lock().unwrap(); l.push(rows.len()); rows.len() == 2 }
fn show_edit_button() { BUTTON.store(true, SeqCst) }
fn print_page(code: &str) { *SHEET.lock().unwrap() = code.into() }
static SHEET: Mutex<String> = Mutex::new(String::new());
fn user_confirmed(device: &str, code: &str) -> bool { !device.is_empty() && !code.is_empty() }
fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..200 { if done() { return } std::thread::sleep(Duration::from_millis(100)) }
    panic!("not in time: {what}")
}
fn titles(rows: &[Doc<Item>]) -> Vec<&str> { rows.iter().map(|r| r.fields.title.as_str()).collect() }

#[test]
#[allow(unused, clippy::all)]
fn the_snippets() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let server = std::env::var("MINDOODB_SERVER_URL")?;
    let identity_file = std::fs::read_to_string(std::env::var("MINDOODB_SERVER_USER")?)?;
    let identity_password = std::env::var("MINDOODB_SERVER_PASSWORD")?;
    let root = std::env::temp_dir().join(format!("mindoodb-snippets-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    // The paths in the snippets start here.
    std::env::set_current_dir(&root)?;
    let password = String::from("secret");
    {
        //@ create
        assert!(team.is_admin());
    }
    let mut opened = false;
    {
        let directory = PathBuf::from("data/team");
        //@ open
        //@@ \n} ==> \n    opened = team.is_admin();\n}
    }
    assert!(opened);
    let team = Tenant::open("data/team", &password)?;
    {
        //@ publish
    }
    team.database("shopping").create(&json!({ "title": "Milk" }))?;
    team.sync(&["shopping"])?;
    let the_link = {
        //@ invite
        link
    };
    {
        let (directory, link) = (PathBuf::from("ben"), the_link);
        //@ ask
        assert_eq!(team.join_requests()?.iter().map(|r| r.code.clone()).collect::<Vec<_>>(), [code]);
    }
    {
        //@ approve
        assert!(team.join_requests()?.is_empty());
    }
    {
        let directory = PathBuf::from("ben");
        //@ enter
    }
    let ben = Tenant::open("ben", &password)?;
    assert_eq!(titles(&ben.database("shopping").query::<Item>(())?), ["Milk"]);
    let carla = {
        let directory = PathBuf::from("carla");
        //@ request
        //@@ Ben Miller ==> Carla Jones
        let bens = bens.unwrap();
        assert!(bens.is_approved()?);
        bens
    };
    {
        let (directory, phone) = (PathBuf::from("tablet"), team.clone());
        //@ device
        let tablet = tablet.unwrap();
        assert!(tablet.is_approved()?);
        assert_eq!(phone.own_devices()?.iter().map(|d| d.label.clone()).collect::<Vec<_>>(), ["Anna's tablet"]);
        //@ shareAdminKey
        tablet.sync(&[])?;
        //@ openAdminKey
        //@@ // On the phone, after a sync. ==> phone.sync(&[])?;\n//
        //@@ // On the tablet, after a sync: ==> tablet.sync(&[])?;
        assert_eq!(tablet.admin_key().state()?.access, AdminAccess::Open);
        tablet.sync(&[])?;
        phone.sync(&[])?;
    }
    let sheet = SHEET.lock().unwrap().clone();
    team.admin_key().open(&sheet)?;
    {
        let phone = team.clone();
        //@ removeDevice
        assert!(phone.own_devices()?.is_empty());
    }
    {
        let anna = team.clone();
        carla.sync(&[])?; // brings the public keys of the two
        ben.sync(&[])?;
        anna.sync(&[])?;
        //@ contacts
        //@@ "Cleo Jones/Acme", "Dora Lee/Acme" ==> "Carla Jones/Acme"
        carla.sync(&[])?;
        ben.sync(&[])?;
        let (of_ben, of_cleo) = (ben.recovery().help("Anna Smith/Acme")?, carla.recovery().help("Anna Smith/Acme")?);
        let (text_of_ben, password_of_ben, text_of_cleo, password_of_cleo) = (of_ben.text, of_ben.password, of_cleo.text, of_cleo.password);
        let directory = PathBuf::from("back");
        //@ comeBack
        assert!(back.unwrap().is_approved()?);
        team.sync(&[])?;
    }
    {
        std::thread::sleep(std::time::Duration::from_secs(62));
        let sheet_password = String::from("my first school");
        let mut printed_code = sheet.clone();
        let sheet_text = {
            let (anna, directory, sheet_password) = (team.clone(), PathBuf::from("fromSheet"), sheet_password.clone());
            //@ recoverySheet
            assert!(back.unwrap().is_approved()?);
            let text = SHEET.lock().unwrap().clone();
            text
        };
        team.sync(&[])?;
        // Two came back that nobody uses. `share` would ask about them. The other ones here are the rescue devices.
        for d in team.own_devices()?.into_iter().filter(|d| d.label.starts_with("Anna's new")) {
            team.remove_own_device(&d)?;
        }
        let device = |at: &str, label: &str| Tenant::request_to_join(&PathBuf::from(at), "Anna Smith/Acme", "secret", label);
        team.add_own_device(&device("tablet2", "Anna's tablet")?)?;
        let tablet = Tenant::enter(&PathBuf::from("tablet2"), &password, Some(&server))?.unwrap();
        tablet.sync(&[])?;
        {
            //@ openWithSheet
            assert_eq!(tablet.admin_key().state()?.access, AdminAccess::Locked);
        }
        let phone = team.clone();
        phone.admin_key().lock();
        {
            let request = device("laptop", "Anna's laptop")?;
            //@ laterDevice
            assert!(devices.iter().any(|d| d == "Anna's laptop"));
        }
        phone.admin_key().lock();
        {
            //@ lostDevice
            assert!(sheet.devices.iter().any(|d| d == "Anna's laptop") && !sheet.devices.iter().any(|d| d == "Anna's tablet"));
            printed_code = sheet.code;
        }
        assert!(tablet.sync(&[]).is_err());
        {
            std::thread::sleep(std::time::Duration::from_secs(62));
            let (directory, printed_code) = (PathBuf::from("lost"), printed_code.clone());
            let mut access = None;
            //@ adminBack
            //@@ open(&printed_code)?; ==> open(&printed_code)?;\n    access = Some(phone.admin_key().state()?.access);
            assert_eq!(access, Some(AdminAccess::Open));
        }
        team.sync(&[])?;
        team.admin_key().open(&printed_code)?;
    }
    {
        //@ write
        let now = notes.document::<Object>(&id)?.unwrap();
        assert_eq!((&now["title"], &now["done"]), (&json!("Milk"), &json!(true)));
    }
    {
        let films = team.database("films");
        let id = films.create(&json!({ "title": "The Sea" }))?;
        //@ edit
        let film = films.document::<Value>(&id)?.unwrap();
        assert_eq!((&film["likes"], &film["tags"], &film["cast"]["lead"]), (&json!(1), &json!(["blue"]), &json!("Eva")));
    }
    {
        let notes = team.database("live");
        notes.create(&json!({ "title": "Milk", "done": false }))?;
        let watching = std::thread::spawn({ let notes = notes.clone(); move || -> Result<()> {
            //@ live
            //@@ show_list(rows?); ==> if show_list(rows?) { break }
            Ok(())
        }});
        until("the first list", || *LISTS.lock().unwrap() == [1]);
        notes.create(&json!({ "title": "Bread", "done": false }))?;
        watching.join().unwrap()?;
        assert_eq!(LISTS.lock().unwrap().last(), Some(&2));
    }
    {
        ben.database("shopping").create(&json!({ "title": "Tea" }))?;
        ben.sync(&["shopping"])?;
        //@ sync
        assert_eq!(BAR.load(SeqCst), 100);
        let count = || team.database("shopping").query::<Item>(()).unwrap().len();
        assert_eq!(count(), 2);
        std::thread::sleep(Duration::from_secs(1));
        ben.database("shopping").create(&json!({ "title": "Jam" }))?;
        ben.sync(&["shopping"])?;
        until("the news of the server", || count() == 3);
    }
    {
        let trips = team.database("trips");
        let trip = trips.create(&json!({ "title": "Lisbon" }))?;
        std::fs::write("tram.jpg", "a picture")?;
        //@ files
        assert_eq!((bytes, std::fs::read("copy.jpg")?), (b"a picture".to_vec(), b"a picture".to_vec()));
        assert_eq!(trips.files(&trip)?[0].file_name, "tram.jpg");
    }
    {
        let id = team.database("deals").create(&json!({ "state": Atomic("open"), "amount": 2000 }))?;
        //@ agents
        assert_eq!(deals.history(&id, 0, 50)?.changes[1].agent.as_ref(), Some(&agent));
        //@ fieldHistory
        assert_eq!((times.values.len(), ways.transitions.len(), people.stats[0].changes, weeks.points.last().unwrap().count), (2, 2, 1, 1));
        assert_eq!(deals.agent_runs(&AgentRunsQuery::default())?.runs[0].run_id.as_deref(), Some("7f3a"));
    }
    {
        let id = team.database("products").create(&json!({ "title": "Pen", "price": 10 }))?;
        //@ drafts
        assert_eq!(team.database("products").document::<Object>(&id)?.unwrap()["price"], 12);
    }
    {
        let db = team.database("cinema");
        for (title, likes) in [("The Sea", 1), ("Deep sea", 12), ("By the sea", 30), ("Land", 40)] { db.create(&json!({ "title": title, "likes": likes }))?; }
        //@ query
        assert_eq!(films.iter().map(|f| f.fields.title.as_str()).collect::<Vec<_>>(), ["By the sea", "Deep sea"]);
        assert_eq!(all.len(), 4);
    }
    {
        for amount in [1, 3] { team.database("orders").create(&json!({ "region": "North", "amount": amount }))?; }
        //@ aggregate
        let totals = &sales["groups"][0]["totals"];
        assert_eq!((totals["revenue"].as_f64(), totals["average"].as_f64()), (Some(4.), Some(2.)));
    }
    {
        let db = team.database("papers");
        db.create(&json!({ "title": "Invoice 1", "open": true }))?;
        db.create(&json!({ "title": "Letter", "text": "with an invoice", "open": false }))?;
        db.create(&json!({ "title": "Card", "open": true }))?;
        //@ search
        assert_eq!(hits.len(), 2);
        assert_eq!(titles(&open), ["Invoice 1"]);
    }
    {
        let people = team.database("people");
        for (name, country, age) in [("Eva", "France", 30), ("Luc", "France", 40), ("Ana", "Spain", 20)] {
            people.create(&json!({ "name": name, "country": country, "age": age }))?;
        }
        //@ view
        assert_eq!(closed.rows.iter().map(|r| r.value.clone()).collect::<Vec<_>>(), ["France", "Spain"]);
        assert_eq!(closed.rows[0].totals["age"], 70.);
        assert_eq!(open.rows[2..].iter().map(|r| r.values["name"].clone()).collect::<Vec<_>>(), ["Ana"]);
        //@ rows
        assert_eq!(page.rows.len(), 5);
    }
    {
        let customer = team.database("customers").create(&json!({ "name": "Acme" }))?;
        let invoice = team.database("invoices").create(&json!({ "type": "invoice", "customer": customer }))?;
        team.database("invoices").create(&json!({ "type": "line", "invoice": invoice }))?;
        //@ related
        assert_eq!(found[0].includes["customer"]["fields"]["name"], "Acme");
        assert_eq!((found.len(), found[0].includes["lines"].as_array().unwrap().len()), (1, 1));
    }
    {
        let db = team.database("meaning");
        let (numbers, question) = (vec![1f32, 0., 0.5], vec![1f32, 0.1, 0.4]);
        //@ near
        assert_eq!((found.len(), found[0].fields.title.as_str()), (1, "Sea"));
        assert!(found[0].nearness.unwrap() > 0.9);
    }
    {
        let db = team.database("map");
        db.create(&json!({ "title": "Tower", "lat": 52.5208, "lng": 13.4094 }))?;
        db.create(&json!({ "title": "Open", "open": true, "lat": 52.521, "lng": 13.41 }))?;
        //@ map
        assert_eq!((near.len(), near[0].fields.title.as_str(), on_map.len()), (1, "Open", 2));
    }
    {
        let db = team.database("past");
        let id = db.create(&json!({ "title": "Milk", "open": true }))?;
        std::thread::sleep(Duration::from_millis(30));
        let mark = SystemTime::now();
        std::thread::sleep(Duration::from_millis(30));
        db.update(&id, &json!({ "title": "Ruined" }))?;
        {
            //@ history
            //@@ if let Some(more) ==> assert_eq!((history.changes.len(), history.next.is_none()), (2, true));\nif let Some(more)
            let change = &history.changes[0];
            db.delete(&id)?;
            {
                //@ version
                //@@ println!("{}", before.title); ==> assert_eq!(before.title, "Milk");
            }
            //@ restore
            assert_eq!(db.document::<Item>(&id)?.unwrap().title, "Milk");
        }
        db.update(&id, &json!({ "title": "Ruined again" }))?;
        //@ timeTravel
        //@@ SystemTime::now() - Duration::from_secs(24 * 3600) ==> mark
        assert_eq!(titles(&then), ["Milk"]);
        //@ bringBack
        assert_eq!(db.document::<Item>(&id)?.unwrap().title, "Milk");
    }
    {
        let notes = team.database("notes");
        carla.sync(&[])?; // brings her public key
        team.sync(&[])?;
        {
            //@ readers
            assert_eq!(people.unwrap().len(), 3);
            team.sync(&["notes"])?;
            for reader in [&ben, &carla] {
                reader.sync(&["notes"])?;
                assert_eq!(reader.database("notes").document::<Item>(&id)?.unwrap().title, "Salaries");
            }
        }
        let note = notes.query::<Item>(())?.into_iter().find(|n| n.fields.title == "Milk").unwrap();
        //@ rights
        assert!(BUTTON.load(SeqCst));
        for (reader, may) in [(&ben, true), (&carla, false)] {
            reader.sync(&["notes"])?;
            assert_eq!(reader.database("notes").can(AccessOperation::Change, Some(&note.id), None::<&Object>)?, may);
        }
        //@ leave
        assert!(ben.sync(&[]).is_err());
        carla.sync(&[])?;
    }
    drop((team, ben, carla));
    std::fs::remove_dir_all("data")?;
    {
        //@ quickstart
        //@@ println!("{}", items?.len()); ==> assert_eq!(items?.len(), 1); break;
    }
    std::env::set_current_dir("/")?;
    std::fs::remove_dir_all(&root)?;
    println!("SNIPPETS ALL RAN");
    Ok(())
}
