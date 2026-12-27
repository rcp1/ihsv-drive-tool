// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Drive access for JMC servo drives. Only `app` depends on the GUI.
pub mod app;
pub mod backup;
pub mod compare;
pub mod download;
pub mod fast;
pub mod modbus;
pub mod model;
pub mod ports;
pub mod scope;
pub mod sim;
pub mod state;
pub mod view;
pub mod worker;
