/*
edvar-git-server - A simple git server.
Copyright (C) 2026  Edvar Studio - connect@edvarstudio.com

This program is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by
the Free Software Foundation, either version 3 of the License, or
(at your option) any later version.

This program is distributed in the hope that it will be useful,
but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
GNU General Public License for more details.

You should have received a copy of the GNU General Public License
along with this program.  If not, see <https://www.gnu.org/licenses/>.
*/

/**
 * The server should have a database to store information, but
 * the implementation will be done later and this is not intended to be used as of now.
 */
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
