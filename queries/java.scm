[(line_comment) (block_comment)] @comment
(modifiers [(annotation) (marker_annotation)] @annotation)

(class_declaration name: (_) @name) @symbol.class
(interface_declaration name: (_) @name) @symbol.interface
(enum_declaration name: (_) @name) @symbol.enum
(record_declaration name: (_) @name) @symbol.record
(annotation_type_declaration name: (_) @name) @symbol.annotation
(method_declaration name: (_) @name) @symbol.method
(annotation_type_element_declaration name: (_) @name) @symbol.method
(constructor_declaration name: (_) @name) @symbol.constructor
(compact_constructor_declaration name: (_) @name) @symbol.constructor
(enum_constant name: (_) @name body: (_)) @symbol.const
(constant_declaration declarator: (variable_declarator name: (_) @name)) @symbol.const
; Listed if it is static and final.
(field_declaration declarator: (variable_declarator name: (_) @name)) @symbol.fixed_field
