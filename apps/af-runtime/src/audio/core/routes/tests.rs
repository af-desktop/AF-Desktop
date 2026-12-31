use super::*;

#[test]
fn packs_endpoints_for_each_direction_and_unpacks_known_wrappers() {
    let id = "{0.0.0.00000000}.{example}";
    assert_eq!(
        device_interface_id(id, Direction::Output),
        r"\\?\SWD#MMDEVAPI#{0.0.0.00000000}.{example}#{e6327cad-dcec-4949-ae8a-991e976a79d2}"
    );
    assert_eq!(
        device_interface_id(id, Direction::Input),
        r"\\?\SWD#MMDEVAPI#{0.0.0.00000000}.{example}#{2eef81be-33fa-4800-9670-1cd474972c3f}"
    );
    assert_eq!(unpack(&device_interface_id(id, Direction::Input)), Some(id));
    assert_eq!(unpack(id), Some(id));
    assert_eq!(unpack(""), None);
}

#[test]
fn private_route_interface_requires_explicit_acknowledgement() {
    assert!(acknowledged(S_OK).is_ok());
    assert!(acknowledged(S_FALSE).is_err());
    assert_eq!(
        acknowledged(E_NOINTERFACE).unwrap_err().code(),
        E_NOINTERFACE
    );
}
