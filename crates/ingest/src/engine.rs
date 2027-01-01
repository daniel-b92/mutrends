//! What differs between engines although they write the same format.
//!
//! [`Report::from_json`] applies it, so all that follows reads the same from every engine. The
//! archive keeps the report as the engine wrote it, and a rebuild applies it again.

use crate::report::Report;

mod stryker_net;

/// Changes `report` to what mutrends takes a report to say.
pub(crate) fn adapt(report: &mut Report) {
    if stryker_net::wrote(report) {
        stryker_net::adapt(report);
    }
}
