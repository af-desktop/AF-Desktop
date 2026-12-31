use super::*;

fn peer(id: &str, container: Option<GUID>, address: &str, connected: bool) -> Peer {
    Peer {
        id: id.into(),
        name: id.into(),
        container,
        address: normalize_address(address),
        connected,
        low_energy: id == "ble",
    }
}

#[test]
fn device_peers_merge_by_physical_container_and_normalized_address() {
    let container = GUID::from_u128(1);
    let groups = group_peers([
        peer("classic", Some(container), "", false),
        peer("ble", None, "00-11-22-33-AA-BB", true),
        peer("join", Some(container), "00:11:22:33:aa:bb", true),
        peer("other", None, "invalid", false),
    ]);
    assert_eq!(groups.len(), 2);
    let device = groups[0].device();
    assert_eq!(device.id, "classic");
    assert!(device.connected);
    assert_eq!(groups[0].0.len(), 3);
    assert_eq!(
        groups[0].connected_le_addresses().collect::<Vec<_>>(),
        vec![0x0011_2233_aabb]
    );
    assert!(!groups[1].device().connected);
}

#[test]
fn gatt_skips_classic_disconnected_and_addressless_peers() {
    let mut missing_address = peer("ble", None, "00-00-00-00-00-00", true);
    missing_address.id = "missing-address".into();
    let group = Group(vec![
        peer("classic", None, "11-22-33-44-55-66", true),
        peer("ble", None, "21-22-33-44-55-66", false),
        missing_address,
    ]);
    assert_eq!(group.connected_le_addresses().next(), None);
}

#[test]
fn missing_identifiers_never_join_different_device_ids() {
    let groups = group_peers([
        peer("first", None, "", true),
        peer("second", None, "", false),
    ]);
    assert_eq!(groups.len(), 2);
}
