use crate::get_default_data_dir;

struct AppDatabase {
    connection: rusqlite::Connection,
}

impl Default for AppDatabase {
    fn default() -> Self {
        let data_dir = get_default_data_dir();
        let db_path = std::path::Path::new(&data_dir).join("main_data.db");
        let conn = rusqlite::Connection::open(db_path).expect("Failed to open database");
        AppDatabase { connection: conn }
    }



    
}
