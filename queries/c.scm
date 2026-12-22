(comment) @comment

(function_definition declarator: (_) @declarator) @symbol.function
; A prototype or a variable, which the declarator tells.
(declaration declarator: (_) @declarator) @symbol.variable
(struct_specifier name: (_) @name body: (_)) @symbol.struct
(union_specifier name: (_) @name body: (_)) @symbol.union
(enum_specifier name: (_) @name body: (_)) @symbol.enum
(type_definition type: (_ body: (_) @body) declarator: (_) @declarator) @symbol.type
(type_definition declarator: (_) @declarator) @symbol.type
(preproc_def name: (_) @name value: (_)) @symbol.macro
(preproc_function_def name: (_) @name) @symbol.macro
