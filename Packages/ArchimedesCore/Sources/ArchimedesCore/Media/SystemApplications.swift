import Foundation

/// The two applications a RISC OS 3.1 hard disc needs in its root directory,
/// set up as Acorn's own were (their 0.56 !System and 0.58 !Scrap, from
/// January 1992), but written for MacArch: the files, help text and icons
/// here are new, not copied from Acorn's discs.
///
/// - !System holds modules that applications share, in !System.Modules.
///   Applications find them through System:Modules (System$Path), and
///   installers such as Acorn C/C++'s add theirs to <System$Dir>.Modules.
/// - !Scrap is where applications put a document while passing it to
///   another (Wimp$Scrap) and keep other temporary files (Wimp$ScrapDir).
///
/// Neither ROM sets these variables; the Filer runs each application's
/// !Boot the first time it shows the directory holding it. As with Acorn's,
/// !Boot only sets a variable that isn't already set, so the first !System
/// or !Scrap seen is the one used; double-clicking one (its !Run) makes it
/// the one used.
public enum SystemApplications {
    /// The files and (empty) directories, under !System and !Scrap.
    public static func items(date: Date = Date()) -> (items: [ADFSHardDiscBuilder.Item], directories: [[String]]) {
        let r = Core.ask("adfs.systemApplications", date.coreTime).value
        return (r[0].items, r[1].paths)
    }
}
