use super::*;
/// The implementation always performs rename itself. A fault injector can
/// force the stricter placement path or veto the syscall, never replace it.
pub trait RenameObserver {
    fn cross_volume(&self) -> bool {
        false
    }
    fn before_rename(&self) -> std::io::Result<()> {
        Ok(())
    }
}
impl RenameObserver for () {}
fn outside_git(path: &Path) -> Result<()> {
    for parent in path.ancestors() {
        match parent.join(".git").symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(Error::Denied),
        }
    }
    Ok(())
}
fn identity(path: &Path) -> Result<(String, String)> {
    let m = path.symlink_metadata()?;
    if !m.is_dir() || m.uid() != nix::unistd::geteuid().as_raw() || path.canonicalize()? != path {
        return Err(Error::Denied);
    }
    Ok((m.dev().to_string(), m.ino().to_string()))
}
impl Worktrees<'_> {
    pub fn reclaim(&self, c: &Checkout, live: ReclaimPrecheck) -> Result<PathBuf> {
        self.reclaim_observed(c, live, &())
    }
    pub fn reclaim_observed(
        &self,
        c: &Checkout,
        live: ReclaimPrecheck,
        observer: &dyn RenameObserver,
    ) -> Result<PathBuf> {
        if c.spec.kind() != CheckoutKind::ManagedWorktree {
            return Err(Error::Denied);
        }
        self.mutate(c,GitMutationKind::Reclaim,Some(live),||{
 let id=c.spec.worktree_id().to_string();
 let key=id.clone();
 let (admin,admin_id,head,branch):(String,String,String,String)=self.db.db.call(move|db|Ok(db.query_row("SELECT admin,admin_identity,head,branch FROM managed_worktrees WHERE id=?",[key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?))?;
 let admin=PathBuf::from(admin);
 let common=admin.parent().and_then(Path::parent).ok_or(Error::Invalid)?;
 let path=&c.path;
 let parent=path.parent().ok_or(Error::Invalid)?;
 let (dev,ino)=identity(path)?;
 private(parent)?;
 outside_git(parent)?;
 let base=data_root(&self.db.root).canonicalize()?.join("trash");
 private(&base)?;
 let mut dest=base.join("worktrees");
 private(&dest)?;
 if observer.cross_volume()||dest.metadata()?.dev()!=path.metadata()?.dev(){
 dest=parent.join(".hex-trash");
 private(&dest).map_err(|_|Error::CrossVolumeRenameBlocked)?;
 }
 outside_git(&dest)?;
 if dest.metadata()?.dev()!=path.metadata()?.dev(){return Err(Error::CrossVolumeRenameBlocked)}
 let trash=dest.join(&id);
 // Retain per-tree reflogs and private refs. Moving just this registration
 // frees the branch without pruning unrelated, possibly offline worktrees.
 let archive=common.join("hex-retired");
 private(&archive)?;
 let archive=archive.join(&id);
 if admin.parent()!=Some(common.join("worktrees").as_path())||admin.canonicalize()?!=admin||
 workspace::fingerprint(&admin)?!=admin_id||crate::memory::path_digest(common)?!=c.spec.common_dir_id().digest()||
 !path.join(".git").symlink_metadata()?.is_file()||
 git(path,&["rev-parse","--absolute-git-dir"])?!=text(&admin)?||
 fs::read_to_string(admin.join("gitdir"))?.trim_end()!=text(&path.join(".git"))?||
 admin.join("locked").try_exists()?||admin.join("index.lock").try_exists()?||
 archive.try_exists()?||trash.try_exists()?{return Err(Error::Denied)}
 let record=(id.clone(),text(&trash)?.to_owned(),dev,ino,text(path)?.to_owned(),text(&admin)?.to_owned(),text(&archive)?.to_owned());
 self.db.db.write(move|db|{
 db.execute("INSERT INTO worktree_trash VALUES(?,?,?,?,?,?,?,0) ON CONFLICT(id) DO UPDATE SET trash_path=excluded.trash_path WHERE ready=0",record)?;
 Ok(())
 })?;
 let result=(||{
 observer.before_rename()?;
 self.verify(c)?;
 if git(path,&["rev-parse","HEAD"])?!=head||git(path,&["symbolic-ref","--short","HEAD"])?!=branch||
 !git(path,&["status","--porcelain","--untracked-files=all","--ignored","--ignore-submodules=none"])?.is_empty()||
 workspace::fingerprint(path)?!=c.identity||workspace::fingerprint(&admin)?!=admin_id||self.busy(c)?{return Err(Error::Denied)}
 fs::rename(path,&trash)?;
 Ok(())
 })();
 if let Err(e)=result{
 self.db.db.write(move|db|{db.execute("DELETE FROM worktree_trash WHERE id=? AND ready=0",[id])?;Ok(())})?;
 return match e{Error::Io(err) if err.raw_os_error()==Some(nix::libc::EXDEV)=>Err(Error::CrossVolumeRenameBlocked),_=>Err(e)}
 }
 // A failed second rename is not a tombstone. Restore the original if
 // possible, otherwise retain both assets and the pending journal row.
 if workspace::fingerprint(&admin)?!=admin_id||fs::rename(&admin,&archive).is_err(){
 if !path.try_exists()?{fs::rename(&trash,path)?}
 return Err(Error::OutcomeUnknown)
 }
 self.db.finish_move(id)?;
 Ok(trash)
 })
    }
}
impl Store {
    fn finish_move(&self, id: String) -> Result<()> {
        self.db.write(move |db| {
            db.execute("UPDATE worktree_trash SET ready=1 WHERE id=?", [&id])?;
            db.execute("DELETE FROM managed_worktrees WHERE id=?", [id])?;
            Ok(())
        })
    }
    pub fn reap_worktrees(&self, limit: usize) -> Result<usize> {
        let _guard = self.scm.reaper.lock().map_err(|_| Error::Stopped)?;
        let jobs=self.db.call(move|db|{
 let mut q=db.prepare("SELECT id,trash_path,dev,ino,original,admin,archive,ready FROM worktree_trash ORDER BY ready DESC,rowid LIMIT ?")?;
 Ok(q.query_map([limit.min(16) as i64],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,bool>(7)?)))?.collect::<rusqlite::Result<Vec<_>>>()?)
 })?;
        let mut count = 0;
        for (id, path, dev, ino, original, admin, archive, ready) in jobs {
            let dir = Path::new(&path);
            let parent = dir.parent().ok_or(Error::Invalid)?;
            let source = Path::new(&original);
            let private_trash = source.parent().ok_or(Error::Invalid)?.join(".hex-trash");
            if id.parse::<WorktreeId>().is_err()
                || parent.join(&id) != dir
                || (parent != private_trash
                    && parent
                        != data_root(&self.root)
                            .canonicalize()?
                            .join("trash/worktrees"))
            {
                continue;
            }
            if !ready {
                // Never finish a move against a replacement checkout after reboot.
                if source.try_exists()?
                    || Path::new(&admin).try_exists()?
                    || !Path::new(&archive).is_dir()
                    || identity(dir).ok() != Some((dev.clone(), ino.clone()))
                {
                    continue;
                }
                self.finish_move(id.clone())?;
            }
            if dir.try_exists()? {
                private(parent)?;
                outside_git(parent)?;
                if identity(dir).ok() != Some((dev, ino)) {
                    continue;
                }
                fs::remove_dir_all(dir)?;
            }
            self.db.write(move |db| {
                db.execute("DELETE FROM worktree_trash WHERE id=?", [id])?;
                Ok(())
            })?;
            count += 1;
        }
        Ok(count)
    }
}

pub(crate) struct Reaper(
    Option<std::thread::JoinHandle<()>>,
    std::sync::mpsc::Sender<()>,
);
impl Reaper {
    pub(crate) fn start(db: Store) -> Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::Builder::new()
            .name("worktree-reaper".into())
            .spawn(move || {
                // One item per tick. Never do recursive I/O under the actor or SCM lock.
                while matches!(
                    rx.recv_timeout(Duration::from_secs(5)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    let _ = db.reap_worktrees(1);
                }
            })?;
        Ok(Self(Some(h), tx))
    }
}
impl Drop for Reaper {
    fn drop(&mut self) {
        let _ = self.1.send(());
        if let Some(h) = self.0.take() {
            let _ = h.join();
        }
    }
}
