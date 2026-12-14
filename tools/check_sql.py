"""Independent SQL constraint/index checks using only synthetic in-memory data."""
import pathlib, sqlite3, unittest
SQL=(pathlib.Path(__file__).resolve().parents[1]/"migrations/001_initial.sql").read_text()
class SchemaTests(unittest.TestCase):
    def setUp(self):
        self.c=sqlite3.connect(":memory:")
        self.c.execute("PRAGMA foreign_keys=ON")
        self.c.executescript(SQL)
        self.c.execute("INSERT INTO sources VALUES('s','fixture://test',?,'synthetic')",("0"*64,))
    def claim(self):
        self.c.execute("INSERT INTO memories(id,claim,source_id,locator,evidence,sensitivity) VALUES('m','星港图书馆','s','message:1','observed','public')")
    def activate(self):
        self.c.execute("UPDATE memories SET state='active',evidence='confirmed',consent='granted',context_mode='default',confirmation_source='s',confirmation_locator='message:2'")
    def test_candidate_not_indexed(self):
        self.claim();self.assertEqual(self.c.execute("SELECT count(*) FROM memory_fts").fetchone()[0],0)
    def test_cjk_update_delete(self):
        self.claim();self.activate()
        self.assertEqual(self.c.execute("SELECT memory_id FROM memory_fts WHERE memory_fts MATCH ?",('"图书馆"',)).fetchone()[0],'m')
        self.c.execute("UPDATE memories SET state='revoked',consent='withdrawn',context_mode='never'")
        self.assertEqual(self.c.execute("SELECT count(*) FROM memory_fts").fetchone()[0],0)
        self.c.execute("DELETE FROM memories");self.assertEqual(self.c.execute("PRAGMA integrity_check").fetchone()[0],'ok')
    def test_invalid_activation(self):
        self.claim()
        with self.assertRaises(sqlite3.IntegrityError):self.c.execute("UPDATE memories SET state='active'")
    def test_null_confirmation_locator_rejected(self):
        self.claim()
        with self.assertRaises(sqlite3.IntegrityError):
            self.c.execute("UPDATE memories SET state='active',evidence='confirmed',consent='granted',confirmation_source='s'")
    def test_foreign_key(self):
        with self.assertRaises(sqlite3.IntegrityError):self.c.execute("INSERT INTO memories(id,claim,source_id,locator,evidence,sensitivity) VALUES('m','claim','absent','x','observed','public')")
    def test_private_default_rejected(self):
        self.claim();self.activate()
        with self.assertRaises(sqlite3.IntegrityError):self.c.execute("UPDATE memories SET sensitivity='private'")
    def test_unknown_enum(self):
        self.claim()
        with self.assertRaises(sqlite3.IntegrityError):self.c.execute("UPDATE memories SET evidence='model_confirmed'")
if __name__=='__main__':
    print('SQLite',sqlite3.sqlite_version);unittest.main(verbosity=2)
